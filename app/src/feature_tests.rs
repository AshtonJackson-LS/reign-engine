//! Tests for animation, text, sound and changing scenes, played through a
//! real project folder as a game would.

use reign::assets::{AnimationClip, AssetDb, ClipFrame, Handle, LoopMode, to_ron};
use reign::behaviour::{Behaviours, Schedule};
use reign::core::InputFrame;
use reign::scene::ComponentRegistry;

use crate::components::register_builtins;
use crate::editor::Project;
use crate::prelude::*;
use crate::runtime::{self, Event, register_builtin_behaviours, schedule};
use crate::view::current_frame;
use crate::{font, starter};

/// Writes down every message it gets, and does what its fields ask.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
struct Probe {
    heard: Vec<String>,
    /// Played with `ctx.play_sound` on the first tick.
    sound: String,
    /// Switched to with `ctx.play_animation` on tick `at`.
    animation: String,
    /// Entered with `ctx.load_scene` on tick `at`.
    scene: String,
    at: u64,
}

impl Behaviour<World> for Probe {
    fn fixed_update(ctx: &mut Ctx, me: ObjectId) {
        let Some(probe) = ctx.get::<Probe>(me).cloned() else { return };
        if ctx.tick() == 0 && !probe.sound.is_empty() {
            ctx.play_sound(&probe.sound);
        }
        if ctx.tick() == probe.at {
            if !probe.animation.is_empty() {
                ctx.play_animation(me, &probe.animation);
            }
            if !probe.scene.is_empty() {
                ctx.load_scene(&probe.scene);
            }
        }
        let tick = ctx.tick();
        ctx.set_text(me, format!("tick {tick}"));
    }

    fn on_message(ctx: &mut Ctx, me: ObjectId, msg: &Envelope<Message>) {
        if let Message::Custom { name, value } = &msg.body
            && let Some(probe) = ctx.get_mut::<Probe>(me)
        {
            probe.heard.push(format!("{name}:{value}"));
        }
    }
}

/// Asks to be kept across scenes when it starts, and counts its starts and
/// updates. `hat` points at an object under it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
struct Keeper {
    starts: u32,
    updates: u32,
    hat: Option<ObjectId>,
}

impl Behaviour<World> for Keeper {
    fn start(ctx: &mut Ctx, me: ObjectId) {
        ctx.keep_across_scenes(me);
        ctx.get_mut::<Keeper>(me).unwrap().starts += 1;
    }

    fn fixed_update(ctx: &mut Ctx, me: ObjectId) {
        ctx.get_mut::<Keeper>(me).unwrap().updates += 1;
    }
}

/// Fires `prefab` at the object called "Target" on its first two ticks.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
struct Gun {
    prefab: String,
    /// What `ctx.spawn` gave back, in order.
    shots: Vec<Option<ObjectId>>,
}

impl Behaviour<World> for Gun {
    fn fixed_update(ctx: &mut Ctx, me: ObjectId) {
        assert_eq!(ctx.find("Nobody"), None);
        if ctx.tick() >= 2 {
            return;
        }
        let Some(gun) = ctx.get::<Gun>(me).cloned() else { return };
        let target = ctx.find("Target").expect("finds the target by name");
        let at = ctx.position(target);
        let shot = ctx.spawn(&gun.prefab, at);
        // It's in the scene already, so it can be set up straight away.
        if let Some(bullet) = shot.and_then(|b| ctx.get_mut::<Bullet>(b)) {
            bullet.speed = 7;
        }
        ctx.get_mut::<Gun>(me).unwrap().shots.push(shot);
    }
}

/// Counts its updates, and the ones that came before its `start`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
struct Bullet {
    speed: i32,
    started: bool,
    updates: u32,
    before_start: u32,
}

impl Behaviour<World> for Bullet {
    fn start(ctx: &mut Ctx, me: ObjectId) {
        ctx.get_mut::<Bullet>(me).unwrap().started = true;
    }

    fn fixed_update(ctx: &mut Ctx, me: ObjectId) {
        let b = ctx.get_mut::<Bullet>(me).unwrap();
        b.updates += 1;
        if !b.started {
            b.before_start += 1;
        }
    }
}

/// Plays its object's particles on tick `play_at` and stops them on tick
/// `stop_at`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
struct Sparker {
    play_at: u64,
    stop_at: u64,
}

impl Behaviour<World> for Sparker {
    fn fixed_update(ctx: &mut Ctx, me: ObjectId) {
        let Some(s) = ctx.get::<Sparker>(me).cloned() else { return };
        if ctx.tick() == s.play_at {
            ctx.play_particles(me);
        }
        if ctx.tick() == s.stop_at {
            ctx.stop_particles(me);
        }
    }
}

/// Walks its object 1 pixel right each tick, and calls `ctx.clear_trail`
/// on tick `clear_at` (never, if 0).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
struct Walker {
    clear_at: u64,
}

impl Behaviour<World> for Walker {
    fn fixed_update(ctx: &mut Ctx, me: ObjectId) {
        let Some(w) = ctx.get::<Walker>(me).cloned() else { return };
        ctx.translate(me, FxVec2::from_px(1, 0));
        if w.clear_at != 0 && ctx.tick() == w.clear_at {
            ctx.clear_trail(me);
        }
    }
}

/// Turns its object a degree a tick and grows it a 1/256 a tick, through
/// the script calls, and writes down what they read back. Keeps `upright`
/// level in the world with `ctx.set_rotation`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
struct Spinner {
    rotation: Fx,
    scale: FxVec2,
    upright: Option<ObjectId>,
}

impl Behaviour<World> for Spinner {
    fn fixed_update(ctx: &mut Ctx, me: ObjectId) {
        ctx.rotate(me, Fx::ONE);
        let grown = ctx.scale(me) + FxVec2::new(Fx::from_raw(1), Fx::from_raw(1));
        ctx.set_scale(me, grown);
        let (rotation, scale) = (ctx.rotation(me), ctx.scale(me));
        if let Some(upright) = ctx.get::<Spinner>(me).and_then(|s| s.upright) {
            ctx.set_rotation(upright, Fx::ZERO);
        }
        if let Some(s) = ctx.get_mut::<Spinner>(me) {
            (s.rotation, s.scale) = (rotation, scale);
        }
    }
}

/// A project on disk with its assets open, and what plays it.
struct Game {
    project: Project,
    db: AssetDb,
    registry: ComponentRegistry,
    behaviours: Behaviours<World>,
    schedule: Schedule<World>,
}

impl Game {
    /// A new project with `files` (path in `assets/`, contents) added.
    fn new(name: &str, files: &[(&str, Vec<u8>)]) -> Game {
        let dir = std::env::temp_dir().join(format!("reign-feature-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let project = Project::open(dir).expect("project opens");
        for (path, bytes) in files {
            let file = project.assets().join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, bytes).unwrap();
        }
        let db = AssetDb::loose(project.assets()).expect("assets load");
        let mut registry = ComponentRegistry::new();
        register_builtins(&mut registry);
        registry
            .register::<Probe>()
            .register::<Gun>()
            .register::<Bullet>()
            .register::<Sparker>()
            .register::<Walker>()
            .register::<Spinner>()
            .register::<Keeper>();
        let mut behaviours = Behaviours::new();
        register_builtin_behaviours(&mut behaviours);
        // Bullet after Gun: a bullet fired this tick comes up later in
        // the same FixedUpdate, and must wait for its `start`.
        behaviours
            .behaviour::<Probe>()
            .behaviour::<Gun>()
            .behaviour::<Bullet>()
            .behaviour::<Sparker>()
            .behaviour::<Walker>()
            .behaviour::<Spinner>()
            .behaviour::<Keeper>();
        Game { project, db, registry, behaviours, schedule: schedule() }
    }

    fn run(&self, world: &mut World, ticks: u32) -> Vec<Event> {
        let mut events = Vec::new();
        for _ in 0..ticks {
            events.extend(runtime::tick(
                world,
                InputFrame::default(),
                &self.behaviours,
                &self.schedule,
                &self.registry,
                Some(&self.db),
            ));
        }
        events
    }
}

impl Drop for Game {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.project.root);
    }
}

/// A clip over the built-in shapes (no grid, so a frame's cell is the
/// sheet's nth sprite): each frame lasts 100 ms, which is 12 ticks.
fn clip(cells: &[u32], mode: LoopMode, event_on: Option<(usize, &str)>) -> Vec<u8> {
    let frames = cells
        .iter()
        .enumerate()
        .map(|(i, &cell)| ClipFrame {
            cell,
            ms: 100,
            event: event_on.filter(|(at, _)| *at == i).map(|(_, name)| name.to_owned()),
            ..ClipFrame::default()
        })
        .collect();
    let clip = AnimationClip { sheet: starter::shapes_sheet(), mode, frames, ..Default::default() };
    ron::ser::to_string(&clip).unwrap().into_bytes()
}

/// A short, silent 16-bit mono WAV.
fn wav() -> Vec<u8> {
    let samples = [0u8; 64];
    let mut out = Vec::new();
    out.extend(b"RIFF");
    out.extend((36 + samples.len() as u32).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(1u16.to_le_bytes()); // PCM
    out.extend(1u16.to_le_bytes()); // mono
    out.extend(22050u32.to_le_bytes());
    out.extend(44100u32.to_le_bytes()); // bytes a second
    out.extend(2u16.to_le_bytes()); // bytes a sample
    out.extend(16u16.to_le_bytes());
    out.extend(b"data");
    out.extend((samples.len() as u32).to_le_bytes());
    out.extend(samples);
    out
}

#[test]
fn projects_get_a_font_that_new_text_uses() {
    let game = Game::new("font", &[]);
    assert_eq!(game.db.path(font::FONT).as_deref(), Some("Reign/Font.font.ron"));
    let loaded = game.db.load(font::font()).expect("the font loads");
    assert_eq!(*loaded, font::asset());
    let texture = game.db.load(loaded.texture).expect("its texture loads");
    assert_eq!((texture.image.width, texture.image.height), (96, 48));

    let text = Text { text: "Score: 10\nHi".into(), scale: 2, ..Text::default() };
    assert_eq!(text.font, font::font());
    assert_eq!(text.size(loaded.cell), [9 * 6 * 2, 2 * 8 * 2]);
    assert_eq!(text.align_offset(108), 0);
    let centred = Text { align: TextAlign::Center, ..text.clone() };
    assert_eq!(centred.align_offset(108), 54);
    // The font file is a plain asset: it round-trips through its text.
    assert_eq!(to_ron(&font::asset()), to_ron(&*loaded));
}

#[test]
fn copies_of_a_mesh_draw_as_one_instanced_call() {
    use crate::scene3d::{Camera3D, MeshRenderer, Shape, Transform3D};
    use reign::core::FxVec3;
    use reign::render::{Renderer, VIEW_HEIGHT, VIEW_WIDTH, wgpu::TextureFormat};
    let size = (VIEW_WIDTH, VIEW_HEIGHT);
    let mut r = match pollster::block_on(Renderer::headless(size, TextureFormat::Rgba8UnormSrgb)) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("No GPU adapter available ({e}): skipping the instancing test");
            return;
        }
    };
    let game = Game::new("instancing", &[]);
    let mut scene = Scene::new();
    let eye = scene.spawn("Eye");
    let back = FxVec3::new(Fx::ZERO, Fx::from_px(5), Fx::from_px(30));
    scene.insert(eye, Transform3D { position: back, ..Default::default() });
    scene.insert(eye, Camera3D::default());
    // Cubes and spheres, alternating, in object order.
    for i in 0..60 {
        let id = scene.spawn(format!("Thing {i}"));
        let at = FxVec3::new(Fx::from_px(i % 10 - 5), Fx::ZERO, Fx::from_px(i / 10));
        scene.insert(id, Transform3D { position: at, ..Default::default() });
        let shape = if i % 2 == 0 { Shape::Cube } else { Shape::Sphere };
        scene.insert(id, MeshRenderer { shape, ..Default::default() });
    }
    let mut sprites = crate::view::Sprites::default();
    sprites.draw_game(&mut r, &scene, Some(&game.db), reign::render::Color::BLACK);
    assert_eq!(r.mesh_stats(), (2, 60), "one call per shape");
}

#[test]
fn levels_of_detail_follow_screen_size_and_cull_the_smallest() {
    use crate::scene3d::{Camera3D, LodGroup, MeshRenderer, Shape, Transform3D};
    use reign::core::FxVec3;
    use reign::render::{Renderer, VIEW_HEIGHT, VIEW_WIDTH, wgpu::TextureFormat};
    let lod = LodGroup::default();
    assert_eq!(lod.level(0.9).unwrap().detail, 100);
    assert_eq!(lod.level(0.2).unwrap().detail, 40);
    assert_eq!(lod.level(0.02).unwrap().detail, 15);
    assert!(lod.level(0.001).is_none(), "culled");

    let size = (VIEW_WIDTH, VIEW_HEIGHT);
    let mut r = match pollster::block_on(Renderer::headless(size, TextureFormat::Rgba8UnormSrgb)) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("No GPU adapter available ({e}): skipping the LOD test");
            return;
        }
    };
    let game = Game::new("lod", &[]);
    let mut scene = Scene::new();
    let eye = scene.spawn("Eye");
    scene.insert(eye, Transform3D { position: FxVec3::ZERO, ..Default::default() });
    scene.insert(eye, Camera3D::default());
    // Straight ahead (-z): near, middling and very far.
    for (name, z) in [("Near", -3), ("Mid", -10), ("Far", -2000)] {
        let id = scene.spawn(name);
        let at = FxVec3::new(Fx::ZERO, Fx::ZERO, Fx::from_px(z));
        scene.insert(id, Transform3D { position: at, ..Default::default() });
        scene.insert(id, MeshRenderer { shape: Shape::Sphere, ..Default::default() });
        scene.insert(id, LodGroup::default());
    }
    let mut sprites = crate::view::Sprites::default();
    sprites.draw_game(&mut r, &scene, Some(&game.db), reign::render::Color::BLACK);
    // Simplified meshes are made on worker threads: until they're done
    // every level draws the full sphere, so all three share one mesh.
    assert_eq!(r.mesh_stats().0, 1);
    assert!(sprites.take_lods(&mut r, true), "the simplified spheres arrive");
    sprites.draw_game(&mut r, &scene, Some(&game.db), reign::render::Color::BLACK);
    // Near and Mid fill under half the view: both the 40% sphere. Far is
    // too small to see but still casts its shadow, with the 15% one.
    assert_eq!(r.mesh_stats(), (2, 3));
}

#[test]
fn particles_play_in_3d_as_glowing_quads() {
    use crate::particles3d::ParticleSystem3D;
    use crate::scene3d::{Camera3D, Transform3D};
    use reign::core::FxVec3;
    use reign::render::{Renderer, VIEW_HEIGHT, VIEW_WIDTH, wgpu::TextureFormat};
    let size = (VIEW_WIDTH, VIEW_HEIGHT);
    if let Err(e) = pollster::block_on(Renderer::headless(size, TextureFormat::Rgba8UnormSrgb)) {
        eprintln!("No GPU adapter available ({e}): skipping the 3D particle test");
        return;
    }
    let fire = r#"(
        main: (lifetime: (1.0, 1.0), speed: (16.0, 16.0), size: (24.0, 24.0), color: ((255, 120, 0, 255), (255, 120, 0, 255))),
        emission: (rate: 200.0),
        shape: (kind: Point, spread: 20.0),
        render: (mode: Glow, blend: Add),
    )"#;
    let game = Game::new("particles3d", &[("fire.particles.ron", fire.as_bytes().to_vec())]);
    let effect = game.db.handle("fire.particles.ron").expect("the effect");
    let mut scene = Scene::new();
    let eye = scene.spawn("Eye");
    let back = FxVec3::new(Fx::ZERO, Fx::ZERO, Fx::from_px(4));
    scene.insert(eye, Transform3D { position: back, ..Default::default() });
    scene.insert(eye, Camera3D { look_at: "Fire".into(), ..Default::default() });
    let id = scene.spawn("Fire");
    scene.insert(id, Transform3D::default());
    scene.insert(id, ParticleSystem3D { effect, ..Default::default() });
    let orange = |seconds: f32| {
        let frame = crate::headless::render(&game.db, &scene, [0, 0, 0], size, seconds).unwrap();
        frame.chunks(4).filter(|p| p[0] > 150 && p[1] > 40 && p[2] < 80).count()
    };
    assert_eq!(orange(0.0), 0, "nothing yet");
    assert!(orange(0.5) > 200, "a glowing plume");
}

#[test]
fn the_material_preview_draws_with_the_games_renderer() {
    use reign::render::{Renderer, wgpu::TextureFormat};
    let size = (1280, 720);
    let mut r = match pollster::block_on(Renderer::headless(size, TextureFormat::Rgba8UnormSrgb)) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("No GPU adapter available ({e}): skipping the material preview test");
            return;
        }
    };
    let game = Game::new("material-preview", &[]);
    let mut sprites = crate::view::Sprites::default();
    let red = reign::assets::Material { base_color: [220, 30, 30, 255], ..Default::default() };
    let sky = reign::editor::PreviewSetup::default().sky;
    sprites.draw_material_preview(&mut r, &game.db, &red, false, 0.6, sky);
    let frame = r.read_offscreen().unwrap();
    if let Ok(dir) = std::env::var("REIGN_PREVIEW_PNG") {
        let file = std::fs::File::create(dir).unwrap();
        let mut png = png::Encoder::new(std::io::BufWriter::new(file), size.0, size.1);
        png.set_color(png::ColorType::Rgba);
        png.write_header().unwrap().write_image_data(&frame).unwrap();
    }
    let at = |x: u32, y: u32| {
        let i = ((y * size.0 + x) * 4) as usize;
        [frame[i], frame[i + 1], frame[i + 2]]
    };
    let [r0, g0, b0] = at(640, 360);
    assert!(r0 > 2 * g0.max(b0).max(20), "the sphere is red in the middle: {:?}", at(640, 360));
    let [r1, _, b1] = at(640, 40);
    assert!(b1 > r1, "sky above it: {:?}", at(640, 40));
    // The same material again changes nothing; another colour does.
    sprites.draw_material_preview(&mut r, &game.db, &red, false, 0.6, sky);
    assert_eq!(r.read_offscreen().unwrap(), frame);
    let blue = reign::assets::Material { base_color: [30, 30, 220, 255], ..red };
    sprites.draw_material_preview(&mut r, &game.db, &blue, false, 0.6, sky);
    let [r2, _, b2] = {
        let f = r.read_offscreen().unwrap();
        let i = ((360 * size.0 + 640) * 4) as usize;
        [f[i], f[i + 1], f[i + 2]]
    };
    assert!(b2 > r2, "now blue");
    // A cube, turned to show three faces.
    sprites.draw_material_preview(&mut r, &game.db, &red, true, 0.6, sky);
    let cube = r.read_offscreen().unwrap();
    if let Ok(path) = std::env::var("REIGN_PREVIEW_CUBE_PNG") {
        let file = std::fs::File::create(path).unwrap();
        let mut png = png::Encoder::new(std::io::BufWriter::new(file), size.0, size.1);
        png.set_color(png::ColorType::Rgba);
        png.write_header().unwrap().write_image_data(&cube).unwrap();
    }
    let i = ((360 * size.0 + 640) * 4) as usize;
    assert!(cube[i] > 2 * cube[i + 1].max(cube[i + 2]).max(20), "the cube is red in the middle");
}

#[test]
fn text_effects_draw_a_coloured_copy_behind_the_text() {
    use reign::render::{Renderer, VIEW_HEIGHT, VIEW_WIDTH, wgpu::TextureFormat};
    let size = (VIEW_WIDTH, VIEW_HEIGHT);
    if let Err(e) = pollster::block_on(Renderer::headless(size, TextureFormat::Rgba8UnormSrgb)) {
        eprintln!("No GPU adapter available ({e}): skipping the text effect test");
        return;
    }
    let game = Game::new("text-effect", &[]);
    // Counts whitish and reddish pixels in a white "HI" over black.
    let draw = |effect: TextEffect| {
        let mut scene = Scene::new();
        let id = scene.spawn("Label");
        scene.transform_mut(id).unwrap().position = FxVec2::from_px(40, 40);
        let text = Text {
            text: "HI".into(),
            scale: 4,
            screen: true,
            effect,
            effect_color: Rgba8::rgb(255, 0, 0),
            ..Text::default()
        };
        scene.insert(id, text);
        let frame = crate::headless::render(&game.db, &scene, [0, 0, 0], size, 0.0).unwrap();
        // Near enough: the game's vignette darkens towards the edges.
        let white = frame.chunks(4).filter(|p| p[..3].iter().all(|&c| c > 150)).count();
        let red = frame.chunks(4).filter(|p| p[0] > 120 && p[1] < 60 && p[2] < 60).count();
        (white, red)
    };
    let (white, red) = draw(TextEffect::None);
    assert!(white > 0 && red == 0, "plain: {white} white, {red} red");
    let (shadowed, shadow) = draw(TextEffect::Shadow);
    assert_eq!(shadowed, white, "the text itself is unchanged");
    assert!(shadow > 0, "a shadow shows");
    let (_, outline) = draw(TextEffect::Outline);
    assert!(outline > shadow, "an outline shows more than a shadow: {outline} vs {shadow}");
}

#[test]
fn dropping_a_clip_into_the_view_makes_an_animated_sprite() {
    let files = [("anims/walk.anim.ron", clip(&[0, 1], LoopMode::Loop, None))];
    let game = Game::new("drop-clip", &files);
    let walk: Handle<AnimationClip> = game.db.handle("anims/walk.anim.ron").expect("walk");
    let mut scene = Scene::new();
    let id = crate::editor::object_from_asset(&mut scene, &game.db, walk.guid, None, (10, -20))
        .expect("a clip makes an object");
    assert_eq!(scene.name(id), Some("walk"));
    assert_eq!(scene.transform(id).unwrap().position, FxVec2::from_px(10, -20));
    let animator = scene.get::<Animator>(id).expect("an Animator");
    assert_eq!(animator.clip, walk);
    assert_eq!((animator.clips[0].name.as_str(), animator.clips[0].clip), ("walk", walk));
    let sheet = game.db.load(walk).unwrap().sheet;
    assert_eq!(scene.get::<SpriteRenderer>(id).expect("drawn by a SpriteRenderer").sheet, sheet);
    // Input actions don't make objects.
    let input = game.db.guid("input.ron").expect("every project has input.ron");
    assert_eq!(crate::editor::object_from_asset(&mut scene, &game.db, input, None, (0, 0)), None);
    assert_eq!(scene.len(), 1);
}

#[test]
fn an_animator_steps_through_frames_and_reports_events_and_the_end() {
    let files = [
        ("anims/once.anim.ron", clip(&[0, 1], LoopMode::Once, Some((1, "step")))),
        ("anims/loop.anim.ron", clip(&[2, 3, 4], LoopMode::Loop, None)),
    ];
    let game = Game::new("animator", &files);
    let once: Handle<AnimationClip> = game.db.handle("anims/once.anim.ron").expect("once");
    let looping: Handle<AnimationClip> = game.db.handle("anims/loop.anim.ron").expect("loop");
    let sheet = game.db.load(starter::shapes_sheet()).unwrap();

    let mut scene = Scene::new();
    let id = scene.spawn("Hero");
    scene.insert(id, SpriteRenderer { sheet: starter::shapes_sheet(), ..Default::default() });
    scene.insert(
        id,
        Animator {
            clip: once,
            clips: vec![NamedClip { name: "spin".into(), clip: looping }],
            ..Animator::default()
        },
    );
    scene.insert(id, Probe { animation: "spin".into(), at: 40, ..Probe::default() });
    let mut world = World::new(scene);
    let shown = |world: &World| {
        let sr = world.scene.get::<SpriteRenderer>(id).unwrap();
        let frame = current_frame(&game.db, sr, world.scene.get::<Animator>(id)).expect("a frame");
        sheet.sprites.iter().position(|s| s.rect == frame.rect).expect("one of the shapes")
    };
    let heard = |world: &World| world.scene.get::<Probe>(id).unwrap().heard.clone();

    // Before Play, the first frame.
    assert_eq!(shown(&world), 0);
    game.run(&mut world, 11);
    assert_eq!((shown(&world), heard(&world).len()), (0, 0));
    // The twelfth tick reaches frame 1, which has an event.
    game.run(&mut world, 1);
    assert_eq!(shown(&world), 1);
    assert_eq!(heard(&world), ["step:1"]);
    // 24 ticks in, the clip ends: it holds its last frame and says so once.
    game.run(&mut world, 20);
    assert_eq!(shown(&world), 1);
    assert_eq!(heard(&world), ["step:1", "AnimationFinished:0"]);
    assert_eq!(world.scene.get::<Animator>(id).unwrap().time, 2400);

    // On tick 40 the script switches to "spin", which loops over three shapes.
    game.run(&mut world, 9);
    assert_eq!(world.scene.get::<Animator>(id).unwrap().clip, looping);
    assert_eq!(shown(&world), 2);
    game.run(&mut world, 12);
    assert_eq!(shown(&world), 3);
    game.run(&mut world, 24);
    assert_eq!(shown(&world), 2, "it wrapped around");
    assert_eq!(heard(&world).len(), 2, "a looping clip never finishes");

    // Half speed takes twice as long to change frame.
    let animator = world.scene.get_mut::<Animator>(id).unwrap();
    (animator.time, animator.speed) = (0, 50);
    game.run(&mut world, 23);
    assert_eq!(shown(&world), 2);
    game.run(&mut world, 1);
    assert_eq!(shown(&world), 3);
}

#[test]
fn spatial_sounds_pan_by_where_they_are_in_the_view() {
    use reign::render::VIEW_WIDTH;
    let files = [("sounds/blip.wav", wav())];
    let game = Game::new("pan", &files);
    let blip = game.db.guid("sounds/blip.wav").expect("blip");
    let mut scene = Scene::new();
    let camera = scene.spawn("Main Camera");
    scene.insert(camera, Camera::default());
    scene.transform_mut(camera).unwrap().position = FxVec2::from_px(1000, 0);
    // Half way from the middle of the view to its right edge, and far off
    // to the left.
    let half = VIEW_WIDTH as i32 / 4;
    for (name, x, spatial) in
        [("Right", 1000 + half, true), ("Far", -5000, true), ("Flat", 0, false)]
    {
        let id = scene.spawn(name);
        scene.transform_mut(id).unwrap().position = FxVec2::from_px(x, 0);
        scene
            .insert(id, AudioSource { clip: Handle::new(blip), spatial, ..AudioSource::default() });
    }
    let mut world = World::new(scene);
    let pans: Vec<i8> = game
        .run(&mut world, 1)
        .into_iter()
        .map(|e| match e {
            Event::Sound { pan, .. } => pan,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(pans, [50, -100, 0]);
    assert_eq!(runtime::pan_at(&world.scene, FxVec2::from_px(1000, 77)), 0);
}

#[test]
fn scripts_and_audio_sources_make_sounds() {
    let files = [("sounds/blip.wav", wav()), ("music/theme.wav", wav())];
    let game = Game::new("sound", &files);
    let blip = game.db.guid("sounds/blip.wav").expect("blip");

    let mut scene = Scene::new();
    let script = scene.spawn("Script");
    scene.insert(script, Probe { sound: "sounds/blip.wav".into(), at: 999, ..Probe::default() });
    let source = scene.spawn("Source");
    let at_60 = AudioSource { clip: Handle::new(blip), volume: 60, ..AudioSource::default() };
    scene.insert(source, at_60);
    let quiet = scene.spawn("Quiet");
    scene.insert(quiet, AudioSource { play_on_start: false, ..AudioSource::default() });
    let mut world = World::new(scene);

    // The source plays as it starts; the script on its first update.
    let events = game.run(&mut world, 1);
    assert_eq!(
        events,
        [
            Event::Sound { clip: blip, volume: 60, pan: 0 },
            Event::Sound { clip: blip, volume: 100, pan: 0 }
        ]
    );
    assert_eq!(game.run(&mut world, 5), [], "once each");

    // The mixer reads the files the events name.
    let clip = reign::audio::Clip::wav(&game.db.bytes(blip).unwrap()).expect("a readable wav");
    assert!(clip.seconds() > 0.0);

    // A sound that isn't there is a warning, not a crash.
    let mut scene = Scene::new();
    let script = scene.spawn("Script");
    scene.insert(script, Probe { sound: "sounds/nope.wav".into(), at: 999, ..Probe::default() });
    assert_eq!(game.run(&mut World::new(scene), 2), []);
}

#[test]
fn a_script_changes_scene_and_changes_text() {
    let level2 = r#"(version: 1, objects: [
        (id: (0, 0), name: "Main Camera", components: {"Camera": ()}),
        (id: (1, 0), name: "Sign", components: {"Text": (text: "Level 2"), "Probe": (at: 999)}),
    ])"#;
    let game = Game::new("scenes", &[("scenes/level2.scene.ron", level2.as_bytes().to_vec())]);

    let mut scene = Scene::new();
    let door = scene.spawn("Door");
    scene.insert(door, Text::default());
    scene
        .insert(door, Probe { scene: "scenes/level2.scene.ron".into(), at: 3, ..Probe::default() });
    let mut world = World::new(scene);
    game.run(&mut world, 3);
    assert_eq!(world.scene.name(door), Some("Door"));
    assert_eq!(world.scene.get::<Text>(door).unwrap().text, "tick 2");
    assert_eq!(world.scenes_entered(), 0);

    // The fourth tick asks for level 2; it's there when the tick ends.
    game.run(&mut world, 1);
    let sign = world.scene.walk().into_iter().find(|id| world.scene.name(*id) == Some("Sign"));
    let sign = sign.expect("level 2 loaded");
    assert_eq!(world.scene.len(), 2);
    assert_eq!(world.scenes_entered(), 1, "drawing can tell it's a new scene");
    assert_eq!(world.scene.get::<Text>(sign).unwrap().text, "Level 2");
    // Its Behaviours start and run; the clock carries on.
    game.run(&mut world, 1);
    assert_eq!(world.scene.get::<Text>(sign).unwrap().text, "tick 4");

    // A scene that doesn't exist leaves the game where it is.
    let mut scene = Scene::new();
    let door = scene.spawn("Door");
    scene.insert(door, Probe { scene: "scenes/nowhere.scene.ron".into(), ..Probe::default() });
    let mut world = World::new(scene);
    game.run(&mut world, 2);
    assert_eq!(world.scene.name(door), Some("Door"));
}

#[test]
fn a_zoomed_camera_sees_less_of_the_world_around_it() {
    use reign::render::{VIEW_HEIGHT, VIEW_WIDTH};
    let mut scene = Scene::new();
    assert_eq!(crate::view::camera_view(&scene), ((0.0, 0.0), 1.0), "no camera");
    let id = scene.spawn("Main Camera");
    scene.insert(id, Camera { zoom: 200, ..Camera::default() });
    scene.transform_mut(id).unwrap().position = FxVec2::from_px(100, 50);
    let ((x, y), zoom) = crate::view::camera_view(&scene);
    // Twice as big: a quarter of the view's width either side of it.
    assert_eq!(zoom, 2.0);
    assert_eq!((x, y), (100.0 - VIEW_WIDTH as f32 / 4.0, 50.0 - VIEW_HEIGHT as f32 / 4.0));
    // Old scenes load at 100%, and silly zooms are held in range.
    assert_eq!(Camera::default().scale(), 1.0);
    assert_eq!(Camera { zoom: 0, ..Camera::default() }.scale(), 0.1);
}

#[test]
fn a_camera_can_have_its_own_background() {
    use reign::render::{Renderer, wgpu::TextureFormat};
    let size = (64, 36);
    if let Err(e) = pollster::block_on(Renderer::headless(size, TextureFormat::Rgba8UnormSrgb)) {
        eprintln!("No GPU adapter available ({e}): skipping the background test");
        return;
    }
    let game = Game::new("camera-background", &[]);
    let mut scene = Scene::new();
    let id = scene.spawn("Main Camera");
    scene.insert(id, Camera::default());
    let middle = |scene: &Scene| {
        let f = crate::headless::render(&game.db, scene, [200, 200, 200], size, 0.0).unwrap();
        let i = ((18 * 64 + 32) * 4) as usize;
        [f[i], f[i + 1], f[i + 2]]
    };
    let [r, _, b] = middle(&scene);
    assert!(r > 150 && b > 150, "the project's grey: {r} {b}");
    scene.get_mut::<Camera>(id).unwrap().background = Some(Rgba8::rgb(0, 0, 200));
    let [r, _, b] = middle(&scene);
    assert!(r < 40 && b > 120, "the camera's blue: {r} {b}");
}

#[test]
fn kept_objects_come_along_into_the_next_scene() {
    let level2 = r#"(version: 1, objects: [
        (id: (0, 0), name: "Main Camera", components: {"Camera": ()}),
        (id: (1, 0), name: "Sign", components: {"Text": (text: "Level 2")}),
    ])"#;
    let game = Game::new("keep", &[("scenes/level2.scene.ron", level2.as_bytes().to_vec())]);
    let play = || {
        let mut scene = Scene::new();
        let door = scene.spawn("Door");
        scene.insert(
            door,
            Probe { scene: "scenes/level2.scene.ron".into(), at: 3, ..Probe::default() },
        );
        let player = scene.spawn("Player");
        let hat = scene.spawn_child(player, "Hat");
        scene.insert(player, Keeper { hat: Some(hat), ..Keeper::default() });
        scene.transform_mut(player).unwrap().position = FxVec2::from_px(12, 34);
        let mut world = World::new(scene);
        game.run(&mut world, 6);
        world
    };
    let world = play();
    assert_eq!(world.scenes_entered(), 1);
    let find =
        |name: &str| world.scene.walk().into_iter().find(|id| world.scene.name(*id) == Some(name));
    assert!(find("Sign").is_some(), "level 2 loaded");
    assert!(find("Door").is_none(), "what wasn't kept stayed behind");
    let player = find("Player").expect("the player came along");
    let hat = find("Hat").expect("with what's under it");
    assert_eq!(world.scene.parent(hat), Some(player));
    assert_eq!(world.scene.world_position(player), FxVec2::from_px(12, 34));
    let keeper = world.scene.get::<Keeper>(player).unwrap();
    assert_eq!(keeper.hat, Some(hat), "ids between kept objects follow them");
    assert_eq!((keeper.starts, keeper.updates), (1, 6), "it didn't start again, and kept counting");
    assert!(world.is_kept(player), "and goes on to the scene after");
    assert_eq!(world, play(), "the same every time");
}

#[test]
fn a_script_finds_objects_by_name_and_spawns_prefabs() {
    let mut prefab = Scene::new();
    let root = prefab.spawn("Bullet");
    prefab.insert(root, Bullet::default());
    let prefab = prefab.to_ron().unwrap();
    let game = Game::new("spawn", &[("prefabs/bullet.prefab.ron", prefab.into_bytes())]);

    let play = |path: &str| {
        let mut scene = Scene::new();
        let target = scene.spawn("Target");
        scene.transform_mut(target).unwrap().position = FxVec2::from_px(40, -16);
        let gun = scene.spawn("Gun");
        scene.insert(gun, Gun { prefab: path.into(), ..Gun::default() });
        let mut world = World::new(scene);
        game.run(&mut world, 3);
        let shots = world.scene.get::<Gun>(gun).unwrap().shots.clone();
        (world, shots)
    };

    let (world, shots) = play("prefabs/bullet.prefab.ron");
    let shots: Vec<ObjectId> = shots.into_iter().map(|s| s.expect("spawned")).collect();
    assert_eq!(shots.len(), 2);
    for (shot, updates) in shots.iter().zip([2, 1]) {
        assert_eq!(world.scene.name(*shot), Some("Bullet"));
        assert_eq!(world.scene.world_position(*shot), FxVec2::from_px(40, -16));
        let bullet = world.scene.get::<Bullet>(*shot).unwrap();
        assert_eq!(bullet.speed, 7, "set up on the tick it was spawned");
        assert!(bullet.started);
        assert_eq!(bullet.before_start, 0, "no update before start");
        // Started at the end of the tick it was fired in, updated after.
        assert_eq!(bullet.updates, updates);
    }

    // The same game twice is the same game.
    let (again, _) = play("prefabs/bullet.prefab.ron");
    assert_eq!(world, again);

    // A path with no prefab gives nothing, and the game goes on.
    let (world, shots) = play("prefabs/nothing.prefab.ron");
    assert_eq!(shots, vec![None, None]);
    assert_eq!(world.scene.len(), 2);
}

/// Tags every object it finds tagged "Enemy" "Seen", and counts them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
struct Spotter {
    first: Option<ObjectId>,
    count: u32,
}

impl Behaviour<World> for Spotter {
    fn start(ctx: &mut Ctx, me: ObjectId) {
        let first = ctx.find_with_tag("Enemy");
        let enemies = ctx.find_all_with_tag("Enemy");
        for enemy in &enemies {
            assert!(ctx.has_tag(*enemy, "Enemy"));
            ctx.set_tag(*enemy, "Seen");
        }
        assert!(!ctx.has_tag(me, ""), "nothing is tagged the empty string");
        assert_eq!(ctx.find_with_tag(""), None);
        let spotter = ctx.get_mut::<Spotter>(me).unwrap();
        spotter.first = first;
        spotter.count = enemies.len() as u32;
    }
}

#[test]
fn a_script_finds_objects_by_tag_and_retags_them() {
    let game = Game::new("tags", &[]);
    let mut scene = Scene::new();
    let tagged = |scene: &mut Scene, name: &str, tag: &str, parent: Option<ObjectId>| {
        let id = match parent {
            Some(p) => scene.spawn_child(p, name),
            None => scene.spawn(name),
        };
        scene.object_mut(id).unwrap().tag = tag.into();
        id
    };
    let pack = tagged(&mut scene, "Pack", "", None);
    let a = tagged(&mut scene, "Goblin", "Enemy", Some(pack));
    let b = tagged(&mut scene, "Bat", "Enemy", None);
    let player = tagged(&mut scene, "Hero", "Player", None);
    scene.object_mut(b).unwrap().active = false;
    let spotter = scene.spawn("Spotter");
    scene.insert(spotter, Spotter::default());

    let mut world = World::new(scene);
    let mut behaviours = Behaviours::new();
    behaviours.behaviour::<Spotter>();
    let mut registry = game.registry.clone();
    registry.register::<Spotter>();
    runtime::tick(
        &mut world,
        InputFrame::default(),
        &behaviours,
        &game.schedule,
        &registry,
        Some(&game.db),
    );
    let spotter = world.scene.get::<Spotter>(spotter).unwrap();
    // Hierarchy order (the goblin is under the first root), inactive too.
    assert_eq!((spotter.first, spotter.count), (Some(a), 2));
    for (id, tag) in [(a, "Seen"), (b, "Seen"), (player, "Player"), (pack, "")] {
        assert_eq!(world.scene.object(id).unwrap().tag, tag);
    }
}

#[test]
fn scripts_play_and_stop_particle_systems_and_they_draw_from_the_project() {
    let effect = reign::assets::ParticleEffect {
        main: reign::assets::particles::Main {
            looping: true,
            lifetime: reign::assets::particles::Range(5.0, 5.0),
            ..Default::default()
        },
        emission: reign::assets::particles::Emission { rate: 120.0, ..Default::default() },
        ..Default::default()
    };
    let game = Game::new("particles", &[("fx/sparks.particles.ron", effect.to_ron().into_bytes())]);
    let handle = game.db.handle::<reign::assets::ParticleEffect>("fx/sparks.particles.ron");
    let handle = handle.expect("the effect is an asset");

    let mut scene = Scene::new();
    let torch = scene.spawn("Torch");
    scene.insert(
        torch,
        ParticleSystem { effect: handle, play_on_start: false, ..Default::default() },
    );
    scene.insert(torch, Sparker { play_at: 2, stop_at: 5 });
    let mut world = World::new(scene);
    let mut particles = crate::particles::SceneParticles::default();
    let frame = |world: &World, particles: &mut crate::particles::SceneParticles| {
        particles.sync(&world.scene, &game.db, 1.0 / 30.0, &reign::particles::no_ground);
        particles.particle_count()
    };
    game.run(&mut world, 2);
    assert_eq!(frame(&world, &mut particles), 0, "not playing on start");
    game.run(&mut world, 1);
    let ps = world.scene.get::<ParticleSystem>(torch).unwrap();
    assert_eq!((ps.plays, ps.emitting), (1, true), "the script started it");
    frame(&world, &mut particles);
    let playing = frame(&world, &mut particles);
    assert!(playing >= 7, "emitting at 120 a second: {playing}");
    game.run(&mut world, 3);
    assert!(!world.scene.get::<ParticleSystem>(torch).unwrap().emitting, "the script stopped it");
    let stopped = frame(&world, &mut particles);
    assert_eq!(frame(&world, &mut particles), stopped, "no more once stopped");
    assert!(stopped > 0, "the ones out live on");
}

/// A walking object with a trail, played from tick 0.
fn trail_world(clear_at: u64) -> World {
    let mut scene = Scene::new();
    let ball = scene.spawn("Ball");
    scene.insert(ball, Walker { clear_at });
    // Half a second is 60 ticks; a point for every 4 pixels walked.
    scene.insert(
        ball,
        TrailRenderer {
            time: Fx::from_subpx(0, 128),
            min_vertex_distance: Fx::from_px(4),
            ..Default::default()
        },
    );
    World::new(scene)
}

fn ball_trail(world: &World) -> &TrailRenderer {
    let id = world.scene.iter::<TrailRenderer>().next().unwrap().0;
    world.scene.get::<TrailRenderer>(id).unwrap()
}

#[test]
fn a_moving_object_leaves_a_trail_that_fades_and_replays_exactly() {
    use std::hash::{Hash, Hasher};
    let game = Game::new("trail", &[]);
    let mut world = trail_world(0);
    game.run(&mut world, 40);
    let trail = ball_trail(&world);
    assert_eq!(trail.points.len(), 10, "a point every 4 pixels over 40 ticks of walking");
    assert!(trail.points.windows(2).all(|p| p[0].age > p[1].age), "oldest first");
    // Long past its lifetime the old points are gone, however far it walked.
    game.run(&mut world, 200);
    let trail = ball_trail(&world);
    assert!(trail.points.iter().all(|p| p.age <= trail.lifetime_ticks()));
    assert!(trail.points.len() <= 60 / 4 + 1, "only the last half second: {}", trail.points.len());

    // The same ticks give the same state, trail and all.
    let hash = |ticks| {
        let mut world = trail_world(0);
        game.run(&mut world, ticks);
        let mut h = std::collections::hash_map::DefaultHasher::new();
        world.hash(&mut h);
        h.finish()
    };
    assert_eq!(hash(150), hash(150));
    assert_ne!(hash(150), hash(151), "and the trail is part of the state");
}

#[test]
fn clear_trail_empties_it_and_a_stopped_trail_fades_out() {
    let game = Game::new("trail-clear", &[]);
    let mut world = trail_world(20);
    game.run(&mut world, 21);
    // Cleared on tick 20; the tick's trail system then adds its position.
    assert!(ball_trail(&world).points.len() <= 1, "{}", ball_trail(&world).points.len());

    let id = world.scene.iter::<TrailRenderer>().next().unwrap().0;
    world.scene.get_mut::<TrailRenderer>(id).unwrap().emitting = false;
    game.run(&mut world, 100);
    assert!(ball_trail(&world).points.is_empty(), "no new points, and the rest faded");
}

fn png(pixels: &[[u8; 4]], width: u32, height: u32) -> Vec<u8> {
    let rgba = pixels.iter().flatten().copied().collect();
    reign::assets::encode_png(&reign::assets::RgbaImage { rgba, width, height })
}

#[test]
fn a_sheets_maps_are_packed_into_the_material_the_renderer_shades_with() {
    let clear = [0, 0, 0, 0];
    let game = Game::new(
        "material",
        &[
            ("hero.png", png(&[[10, 20, 30, 255], clear], 2, 1)),
            ("hero_n.png", png(&[[204, 128, 255, 255], [128, 128, 255, 255]], 2, 1)),
            ("hero_m.png", png(&[[77, 77, 77, 255], [255, 255, 255, 255]], 2, 1)),
            ("odd.png", png(&[[1, 2, 3, 255]; 9], 3, 3)),
        ],
    );
    let handle = |path: &str| game.db.handle::<Texture>(path).expect(path);
    let sheet = |normal: &str, mask: &str| SpriteSheet {
        texture: handle("hero.png"),
        normal: if normal.is_empty() { Handle::NONE } else { handle(normal) },
        light_mask: if mask.is_empty() { Handle::NONE } else { handle(mask) },
        ..SpriteSheet::default()
    };
    let material = |s: &SpriteSheet| crate::view::sheet_material(&game.db, s);

    // Both maps: normal x and y, the mask, and "has maps" where the sprite is solid.
    let both = material(&sheet("hero_n.png", "hero_m.png")).expect("a material");
    assert_eq!((both.width, both.height), (2, 1));
    assert_eq!(both.rgba[0..4], [204, 128, 77, 255]);
    assert_eq!(both.rgba[4..8], [0, 0, 0, 0], "see-through pixels have none");
    // One map: the other is flat, or lets all the light in.
    assert_eq!(material(&sheet("hero_n.png", "")).unwrap().rgba[0..4], [204, 128, 255, 255]);
    assert_eq!(material(&sheet("", "hero_m.png")).unwrap().rgba[0..4], [128, 128, 77, 255]);
    // None, or a map of another size: no material at all.
    assert!(material(&sheet("", "")).is_none());
    assert!(material(&sheet("odd.png", "")).is_none(), "a map of the wrong size is ignored");
    assert_eq!(material(&sheet("odd.png", "hero_m.png")).unwrap().rgba[0..4], [128, 128, 77, 255]);
}

#[test]
fn lights_save_in_scenes_and_old_scenes_without_them_load() {
    let game = Game::new("lights", &[]);
    let mut scene = Scene::new();
    let lamp = scene.spawn("Lamp");
    scene.insert(
        lamp,
        Light2D {
            color: Rgba8::rgb(255, 160, 60),
            intensity: Fx::from_subpx(1, 128),
            radius: Fx::from_px(140),
            ..Light2D::default()
        },
    );
    scene
        .insert(lamp, AmbientLight { intensity: Fx::from_subpx(0, 32), ..AmbientLight::default() });
    let text = scene.to_ron().unwrap();
    let back = Scene::from_ron(&text, &game.registry).expect("the scene loads");
    let id = back.iter::<Light2D>().next().expect("the light came back").0;
    let light = back.get::<Light2D>(id).unwrap();
    assert_eq!(light.radius, Fx::from_px(140));
    assert_eq!(light.color, Rgba8::rgb(255, 160, 60));
    assert!(light.on && light.height == Fx::from_px(24), "unwritten fields keep their defaults");
    assert_eq!(back.iter::<AmbientLight>().next().unwrap().1.intensity, Fx::from_subpx(0, 32));
    // A scene file that names the components with nothing in them gets the defaults.
    let bare = text.replace(&light_fields(&text), "()");
    let _ = Scene::from_ron(&bare, &game.registry).expect("empty light components load");
}

/// The text of the `Light2D` component's fields in a scene file, to blank out.
fn light_fields(text: &str) -> String {
    let start = text.find("\"Light2D\": ").map(|i| i + "\"Light2D\": ".len()).unwrap();
    let mut depth = 0;
    for (i, c) in text[start..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return text[start..start + i + 1].to_owned();
                }
            }
            _ => {}
        }
    }
    panic!("unbalanced scene text");
}

#[test]
fn scripts_turn_and_stretch_objects_and_children_follow_the_same_way_every_time() {
    let game = Game::new("spin", &[]);
    let play = || {
        let mut scene = Scene::new();
        let arm = scene.spawn("Arm");
        scene.transform_mut(arm).unwrap().position = FxVec2::from_px(100, 100);
        let hand = scene.spawn_child(arm, "Hand");
        scene.transform_mut(hand).unwrap().position = FxVec2::from_px(20, 0);
        scene.insert(hand, BoxCollider::sized(4, 4));
        let flag = scene.spawn_child(arm, "Flag");
        scene.insert(arm, Spinner { upright: Some(flag), ..Spinner::default() });
        let mut world = World::new(scene);
        game.run(&mut world, 90);
        (world, arm, hand, flag)
    };
    let (world, arm, hand, flag) = play();
    let s = world.scene.get::<Spinner>(arm).unwrap();
    assert_eq!(s.rotation, Fx::from_px(90));
    assert_eq!(s.scale, FxVec2::new(Fx::from_subpx(1, 90), Fx::from_subpx(1, 90)));
    // The hand was 20 along the arm's x: a quarter turn later it hangs
    // below, a little further out as the arm grew.
    let at = world.scene.world_position(hand);
    assert_eq!(at.x, Fx::from_px(100));
    assert_eq!(at.y, Fx::from_px(100) + Fx::from_px(20) * s.scale.y);
    assert_eq!(world.scene.world_rotation(hand), Fx::from_px(90));
    // set_rotation is in the world: the flag stays level by undoing its
    // parent's turn.
    assert_eq!(world.scene.world_rotation(flag), Fx::ZERO);
    assert_eq!(world.scene.transform(flag).unwrap().rotation, Fx::from_px(-90));
    // The hand's collider is where the hand is.
    let boxes = crate::physics::colliders(&world.scene, &|_, _| None);
    assert_eq!(boxes.len(), 1);
    assert_eq!((boxes[0].1.x + boxes[0].1.w / 2, boxes[0].1.y + boxes[0].1.h / 2), (100, 127));
    assert_eq!(play().0, play().0, "the same every time");
}
