//! The game on its own: a window that plays a project's start scene with
//! its Scripts, the same simulation and drawing as the editor's Play mode,
//! with no editor around it.
//!
//! An exported game reads its assets from [`PACK_FILE`] beside the
//! executable (in `Contents/Resources` inside a macOS app), and its title
//! and start scene from [`GAME_FILE`] there. With no pack it falls back to
//! a project's loose `assets/` folder, so `cargo run --bin <crate>-game`
//! plays the project it's built from.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use reign::app::winit::dpi::PhysicalPosition;
use reign::app::winit::event::{ElementState, WindowEvent};
use reign::app::winit::keyboard::{KeyCode, PhysicalKey};
use reign::app::winit::window::{Fullscreen, Window as OsWindow};
use reign::app::{App, AppConfig, Ctx, TickCtx};
use reign::assets::{AssetDb, AssetKind, Prefabs, SceneAsset, prefab};
use reign::behaviour::Behaviours;
use reign::render::Renderer;
use reign::scene::{ComponentRegistry, Scene};
use serde::{Deserialize, Serialize};

use crate::DB;
use crate::audio::Audio;
use crate::components::register_builtins;
use crate::display::{self, WindowMode};
use crate::editor::{PROJECT_FILE, Project};
use crate::net::{NetArgs, NetPlay, NetSim, Runner};
use crate::runtime::{self, Keyboard, Scripts, World, schedule};
use crate::settings::{Settings, Window};
use crate::view::Sprites;

/// The packed assets an exported game ships with.
pub const PACK_FILE: &str = "assets.rpak";

/// The exported game's title, start scene and window, beside [`PACK_FILE`].
pub const GAME_FILE: &str = "game.ron";

/// The scene a game starts on when nothing names another.
pub const MAIN_SCENE: &str = "scenes/main.scene.ron";

/// What [`GAME_FILE`] holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GameInfo {
    /// The window's title.
    pub title: String,
    /// The start scene's asset path, such as `scenes/main.scene.ron`. Empty
    /// picks one with `choose_scene`.
    pub scene: String,
    /// The window the game starts in (Project Settings).
    pub window: Window,
    /// The colour behind everything (Project Settings).
    pub background: [u8; 3],
}

impl Default for GameInfo {
    fn default() -> Self {
        GameInfo {
            title: String::new(),
            scene: String::new(),
            window: Window::default(),
            background: crate::settings::DEFAULT_BACKGROUND,
        }
    }
}

impl GameInfo {
    pub fn read(dir: &Path) -> Option<GameInfo> {
        let text = std::fs::read_to_string(dir.join(GAME_FILE)).ok()?;
        ron::from_str(&text).ok()
    }

    pub fn to_ron(&self) -> String {
        ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default()).unwrap_or_default()
    }
}

/// Every component the game knows: the built-in ones and the project's.
pub(crate) fn registry(scripts: &Scripts) -> ComponentRegistry {
    let mut registry = ComponentRegistry::new();
    register_builtins(&mut registry);
    (scripts.register)(&mut registry);
    registry
}

/// The project's Behaviours.
pub(crate) fn behaviours(scripts: &Scripts) -> Behaviours<World> {
    let mut behaviours = Behaviours::new();
    crate::runtime::register_builtin_behaviours(&mut behaviours);
    (scripts.behaviours)(&mut behaviours);
    behaviours
}

/// Which scene to start on, from the scene assets' paths: `wanted` if it's
/// one of them, else [`MAIN_SCENE`], else the first under `scenes/`, else
/// the first anywhere. Paths are compared sorted, so the choice never
/// depends on the order they're listed in.
pub fn choose_scene(scenes: &[String], wanted: Option<&str>) -> Option<String> {
    let mut sorted: Vec<&String> = scenes.iter().collect();
    sorted.sort();
    if let Some(w) = wanted.filter(|w| !w.is_empty())
        && let Some(found) = sorted.iter().find(|s| s.as_str() == w)
    {
        return Some((*found).clone());
    }
    if let Some(main) = sorted.iter().find(|s| s.as_str() == MAIN_SCENE) {
        return Some((*main).clone());
    }
    sorted.iter().find(|s| s.starts_with("scenes/")).or(sorted.first()).map(|s| (*s).clone())
}

/// The asset paths of every scene in `db`.
pub fn scene_paths(db: &AssetDb) -> Vec<String> {
    db.assets().into_iter().filter(|a| a.kind == AssetKind::Scene).map(|a| a.path).collect()
}

/// Loads a scene asset and stamps its prefab instances, as the editor
/// shows it.
pub fn load_scene(db: &AssetDb, registry: &ComponentRegistry, path: &str) -> Result<Scene, String> {
    let asset = db.load_path::<SceneAsset>(path).map_err(|e| e.to_string())?;
    // The prefab registry also knows PrefabInstance, which saved scenes
    // with prefabs in them hold.
    let prefabs = Prefabs::new(registry.clone());
    let mut scene = Scene::from_ron(&asset.text, prefabs.registry()).map_err(|e| e.to_string())?;
    for e in prefab::expand_all(&mut scene, &prefabs.with(db)) {
        log::warn!("{path}: {e}");
    }
    Ok(scene)
}

/// The folder an exported game's data is in: beside the executable, or a
/// macOS app's `Contents/Resources`.
pub fn data_dir(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    [dir.to_path_buf(), dir.join("../Resources")].into_iter().find(|d| d.join(PACK_FILE).is_file())
}

/// The project folder an executable was built in (`<project>/target/...`),
/// for development runs without a pack.
fn project_around(exe: &Path) -> Option<PathBuf> {
    exe.ancestors()
        .skip(1)
        .find(|d| d.join(PROJECT_FILE).is_file() && d.join("assets").is_dir())
        .map(Path::to_path_buf)
}

/// The running game.
pub struct Player {
    play: Play,
    runner: Rc<Runner>,
    keyboard: Keyboard,
    audio: Audio,
    sprites: Sprites,
    background: reign::render::Color,
    /// Escape freed the cursor; a click in the window takes it back.
    cursor_freed: bool,
    /// Whether the game wanted the cursor locked last frame: when it asks
    /// again (a pause menu closing), Escape's freeing is forgotten.
    wanted_lock: bool,
    /// What the window is, for the game's [`display`] requests.
    screen: Screen,
}

/// The window as display requests last left it.
struct Screen {
    /// Read from the window on the first frame.
    known: bool,
    mode: WindowMode,
    /// The resolution asked for (windowed and exclusive).
    size: Option<(u32, u32)>,
    vsync: bool,
    frame_cap: u32,
    /// A windowed size to ask for next frame: just out of fullscreen, the
    /// window is still putting its old placement back.
    resize_next: Option<(u32, u32)>,
}

impl Default for Screen {
    fn default() -> Self {
        Screen {
            known: false,
            mode: WindowMode::Windowed,
            size: None,
            vsync: true,
            frame_cap: 0,
            resize_next: None,
        }
    }
}

fn mode_of(window: &OsWindow) -> WindowMode {
    match window.fullscreen() {
        None => WindowMode::Windowed,
        Some(Fullscreen::Borderless(_)) => WindowMode::Borderless,
        Some(Fullscreen::Exclusive(_)) => WindowMode::Exclusive,
    }
}

/// Tells [`display`] what the window's monitor offers.
fn report_monitor(window: &OsWindow) {
    if let Some(monitor) = window.current_monitor() {
        let size = monitor.size();
        let modes = monitor.video_modes().map(|m| (m.size().width, m.size().height));
        display::report_monitor((size.width, size.height), modes);
    }
}

/// Sizes the window's inside to `size` and puts it in the middle of its
/// monitor.
fn resize_centred(ctx: &Ctx, (width, height): (u32, u32)) {
    let window = ctx.window();
    ctx.request_size(width, height);
    let Some(monitor) = window.current_monitor() else { return };
    let (inner, outer) = (window.inner_size(), window.outer_size());
    let frame_w = outer.width.saturating_sub(inner.width);
    let frame_h = outer.height.saturating_sub(inner.height);
    let (at, room) = (monitor.position(), monitor.size());
    let x = at.x + (room.width as i32 - (width + frame_w) as i32).max(0) / 2;
    let y = at.y + (room.height as i32 - (height + frame_h) as i32).max(0) / 2;
    window.set_outer_position(PhysicalPosition::new(x, y));
}

impl Screen {
    /// Applies the game's display requests ([`display`]) that change
    /// anything. Never hosted: the editor owns its window.
    fn apply(&mut self, ctx: &mut Ctx) {
        if ctx.is_hosted() {
            return;
        }
        if !self.known {
            self.known = true;
            self.mode = mode_of(ctx.window());
            if self.mode == WindowMode::Windowed {
                let inner = ctx.window().inner_size();
                self.size = Some((inner.width, inner.height));
            }
            display::report_mode(self.mode);
            report_monitor(ctx.window());
        }
        if let Some(size) = self.resize_next.take() {
            resize_centred(ctx, size);
        }
        let asked = display::take_requests();
        if asked.is_empty() {
            return;
        }
        if let Some(on) = asked.vsync
            && on != self.vsync
        {
            self.vsync = on;
            ctx.set_vsync(on);
        }
        if let Some(fps) = asked.frame_cap
            && fps != self.frame_cap
        {
            self.frame_cap = fps;
            ctx.set_frame_cap(fps);
        }
        let mode = asked.mode.unwrap_or(self.mode);
        let resized = asked.size.is_some_and(|s| Some(s) != self.size);
        if let Some(size) = asked.size {
            self.size = Some(size);
        }
        if mode == self.mode && !resized {
            return;
        }
        let window = ctx.window();
        let mode = match mode {
            WindowMode::Windowed => {
                let size = self.size.unwrap_or((1280, 720));
                if self.mode == WindowMode::Windowed {
                    resize_centred(ctx, size);
                } else {
                    window.set_fullscreen(None);
                    self.resize_next = Some(size);
                }
                WindowMode::Windowed
            }
            WindowMode::Borderless => {
                if self.mode != WindowMode::Borderless {
                    window.set_fullscreen(Some(Fullscreen::Borderless(window.current_monitor())));
                }
                WindowMode::Borderless
            }
            WindowMode::Exclusive => {
                let monitor = window.current_monitor();
                let desktop = monitor.as_ref().map(|m| (m.size().width, m.size().height));
                let want = self.size.or(desktop).unwrap_or((1920, 1080));
                let modes: Vec<_> = monitor.map(|m| m.video_modes().collect()).unwrap_or_default();
                let keys: Vec<_> = modes
                    .iter()
                    .map(|m| {
                        (
                            (m.size().width, m.size().height),
                            m.refresh_rate_millihertz(),
                            m.bit_depth(),
                        )
                    })
                    .collect();
                match display::pick_mode(&keys, want) {
                    Some(i) => {
                        window.set_fullscreen(Some(Fullscreen::Exclusive(modes[i].clone())));
                        WindowMode::Exclusive
                    }
                    None => {
                        log::warn!(
                            "the monitor has no {}x{} mode: borderless instead",
                            want.0,
                            want.1
                        );
                        if self.mode != WindowMode::Borderless {
                            window.set_fullscreen(Some(Fullscreen::Borderless(
                                window.current_monitor(),
                            )));
                        }
                        WindowMode::Borderless
                    }
                }
            }
        };
        log::info!("display: {mode:?}, {:?}", self.size);
        self.mode = mode;
        display::report_mode(mode);
        report_monitor(ctx.window());
    }
}

/// Who the world is played by.
enum Play {
    /// This machine alone.
    Local(Box<World>),
    /// Online, with rollback (see [`crate::net`]).
    Net(Box<NetPlay>),
}

impl Player {
    /// The game, online when `net` says where this machine sits.
    pub fn new(scripts: &Scripts, scene: Scene, background: [u8; 3], net: Option<NetArgs>) -> Self {
        let runner = Rc::new(Runner {
            behaviours: behaviours(scripts),
            schedule: schedule(),
            registry: registry(scripts),
            assets: DB.get(),
        });
        let world = World::new(scene);
        let play = match net {
            None => Play::Local(Box::new(world)),
            Some(args) => {
                crate::seat::set_local_seat(args.seat as u8);
                let session = match args.connect(scripts.transport) {
                    Ok(s) => s,
                    Err(e) => {
                        log::error!("can't start the online session: {e}");
                        std::process::exit(1);
                    }
                };
                if args.names.is_empty() {
                    log::info!(
                        "seat {} on UDP port {}, waiting for {:?}",
                        args.seat,
                        args.port,
                        args.peers
                    );
                } else {
                    log::info!("seat {}, waiting for {:?}", args.seat, args.names);
                }
                Play::Net(Box::new(NetPlay::new(
                    session,
                    NetSim::new(world, runner.clone()),
                    args.seat,
                )))
            }
        };
        Player {
            play,
            runner,
            keyboard: Keyboard::default(),
            audio: Audio::default(),
            sprites: Sprites::default(),
            background: crate::view::background(background),
            cursor_freed: false,
            wanted_lock: false,
            screen: Screen::default(),
        }
    }

    fn world(&self) -> &World {
        match &self.play {
            Play::Local(world) => world,
            Play::Net(net) => net.world(),
        }
    }
}

impl App for Player {
    fn tick(&mut self, ctx: &mut TickCtx) {
        if let Play::Local(world) = &mut self.play {
            let r = &*self.runner;
            crate::live::catch_up(world, |world, input| {
                runtime::tick(world, input, &r.behaviours, &r.schedule, &r.registry, DB.get());
            });
        }
        let _t = reign::profile::scope("tick");
        let world = match &self.play {
            Play::Local(world) => world,
            Play::Net(net) => net.world(),
        };
        let input = match crate::live::input(world) {
            Some(input) => input,
            None => self.keyboard.frame_with_ui(Some(ctx.pads()), &world.scene),
        };
        let r = &*self.runner;
        let events = match &mut self.play {
            Play::Local(world) => {
                runtime::tick(world, input, &r.behaviours, &r.schedule, &r.registry, DB.get())
            }
            Play::Net(net) => net.tick(input),
        };
        if events.contains(&runtime::Event::Quit) {
            ctx.exit();
        }
        let world = match &self.play {
            Play::Local(world) => world,
            Play::Net(net) => net.world(),
        };
        {
            let _t = reign::profile::scope("audio");
            self.audio.play(events, world, DB.get());
        }
        if crate::live::ticked(world) {
            ctx.exit();
        }
    }

    fn draw(&mut self, r: &mut Renderer, _alpha: f32) {
        let world = match &self.play {
            Play::Local(world) => world,
            Play::Net(net) => net.world(),
        };
        self.sprites.note_scene(world.scenes_entered());
        self.sprites.draw_game(r, &world.scene, DB.get(), self.background);
    }

    fn mouse_motion(&mut self, _ctx: &mut Ctx, dx: f64, dy: f64) {
        if self.cursor_freed {
            return;
        }
        self.keyboard.mouse_motion(dx, dy);
    }

    fn late_update(&mut self, ctx: &mut Ctx, _frame: &reign::app::Frame) {
        let wanted = self.world().cursor_locked();
        if wanted && !self.wanted_lock {
            self.cursor_freed = false;
        }
        self.wanted_lock = wanted;
        ctx.set_cursor_locked(wanted && !self.cursor_freed);
        self.screen.apply(ctx);
    }

    fn event(&mut self, ctx: &mut Ctx, event: &WindowEvent) {
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                let screen = ctx.renderer().screen_size();
                self.keyboard.cursor(ctx.screen_point(position.x, position.y), screen);
            }
            WindowEvent::CursorLeft { .. } => self.keyboard.cursor(None, (0, 0)),
            _ => {}
        }
        // F11 switches between fullscreen and a window.
        if let WindowEvent::KeyboardInput { event: key, .. } = event
            && key.state == ElementState::Pressed
            && !key.repeat
            && key.physical_key == PhysicalKey::Code(KeyCode::F11)
        {
            ctx.set_fullscreen(!ctx.is_fullscreen());
            self.screen.known = true;
            self.screen.mode = mode_of(ctx.window());
            self.screen.resize_next = None;
            display::report_mode(self.screen.mode);
        }
        // Escape gives the cursor back; clicking in the window locks it again.
        if let WindowEvent::KeyboardInput { event: key, .. } = event
            && key.state == ElementState::Pressed
            && key.physical_key == PhysicalKey::Code(KeyCode::Escape)
        {
            self.cursor_freed = true;
        }
        if let WindowEvent::MouseInput { state: ElementState::Pressed, .. } = event {
            self.cursor_freed = false;
        }
        self.keyboard.event(event);
    }
}

const USAGE: &str = "usage: <game> [PROJECT_DIR] [--scene PATH] [--fullscreen] [--exit-after SECONDS]\n              [--net SEAT PORT PEER[,PEER...]]\n              [--profile FILE] [--ticks FROM-TO] [--input SPEC] [--no-vsync]";

/// Where the assets come from.
enum Source {
    /// An exported game's pack, and the folder it's in.
    Pack(PathBuf),
    /// A project folder's loose assets.
    Project(PathBuf),
}

/// Runs the game: see [`crate::play`].
pub fn run(scripts: Scripts) {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let mut project_dir = None;
    let mut wanted_scene = None;
    let mut fullscreen = false;
    let mut exit_after = None;
    let mut live = crate::live::Live::default();
    let mut net = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if let Some(taken) = live.flag(&arg, || args.next()) {
            if let Err(e) = taken {
                eprintln!("{e}\n{USAGE}");
                std::process::exit(2);
            }
            continue;
        }
        match arg.as_str() {
            "--input" => live.input = args.next(),
            "--fullscreen" => fullscreen = true,
            "--scene" => {
                let Some(path) = args.next() else {
                    eprintln!(
                        "--scene needs an asset path, such as scenes/main.scene.ron\n{USAGE}"
                    );
                    std::process::exit(2);
                };
                wanted_scene = Some(path);
            }
            "--exit-after" => {
                let secs = args.next().and_then(|s| s.parse::<f64>().ok());
                let Some(secs) = secs else {
                    eprintln!("--exit-after needs a number of seconds\n{USAGE}");
                    std::process::exit(2);
                };
                exit_after = Some(Duration::from_secs_f64(secs));
            }
            // Online: this machine's seat (from 0), the UDP port it listens
            // on, and the other machines' addresses in seat order.
            "--net" => {
                let (seat, port, peers) = (args.next(), args.next(), args.next());
                let parsed = match (seat, port, peers) {
                    (Some(s), Some(p), Some(a)) => NetArgs::parse(&s, &p, &a),
                    _ => Err("--net needs a seat, a port and the peers' addresses".to_owned()),
                };
                match parsed {
                    Ok(n) => net = Some(n),
                    Err(e) => {
                        eprintln!(
                            "{e}
{USAGE}"
                        );
                        std::process::exit(2);
                    }
                }
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                return;
            }
            // macOS passes this when an app is launched from Finder.
            s if s.starts_with("-psn_") => {}
            s if s.starts_with('-') => {
                eprintln!("unknown flag {s}\n{USAGE}");
                std::process::exit(2);
            }
            _ => project_dir = Some(PathBuf::from(arg)),
        }
    }

    let exe = std::env::current_exe().unwrap_or_default();
    let source = match project_dir {
        Some(dir) => Some(Source::Project(dir)),
        None => data_dir(&exe)
            .map(Source::Pack)
            .or_else(|| project_around(&exe).map(Source::Project))
            .or_else(|| {
                let cwd = std::env::current_dir().ok()?;
                cwd.join(PROJECT_FILE).is_file().then_some(Source::Project(cwd))
            }),
    };
    let Some(source) = source else {
        log::error!(
            "no {PACK_FILE} beside the game and no project around it: export the game from the editor"
        );
        std::process::exit(1);
    };

    let (db, info) = match &source {
        Source::Pack(dir) => {
            let path = dir.join(PACK_FILE);
            let blob = match std::fs::read(&path) {
                Ok(b) => b,
                Err(e) => {
                    log::error!("can't read {}: {e}", path.display());
                    std::process::exit(1);
                }
            };
            // The database borrows the pack for the whole run.
            let blob: &'static [u8] = Box::leak(blob.into_boxed_slice());
            log::info!("assets from {} ({} bytes)", path.display(), blob.len());
            (AssetDb::packed(blob), GameInfo::read(dir).unwrap_or_default())
        }
        Source::Project(root) => {
            log::info!("assets from the project at {}", root.display());
            let project = Project { root: root.clone() };
            let settings = Settings::read(root);
            let info = GameInfo {
                title: project.title(),
                scene: settings.start_scene,
                window: settings.window,
                background: settings.background,
            };
            (AssetDb::loose(project.assets()), info)
        }
    };
    let db = match db {
        Ok(db) => DB.get_or_init(|| db),
        Err(e) => {
            log::error!("can't read the game's assets: {e}");
            std::process::exit(1);
        }
    };

    if let Err(e) = live.begin(Some(db)) {
        eprintln!("{e}");
        std::process::exit(2);
    }
    let registry = registry(&scripts);
    let wanted = wanted_scene.as_deref().or(Some(info.scene.as_str()));
    let Some(path) = choose_scene(&scene_paths(db), wanted) else {
        log::error!("the game has no scenes");
        std::process::exit(1);
    };
    if let Some(w) = wanted.filter(|w| !w.is_empty() && *w != path) {
        log::warn!("no scene {w}: starting on {path}");
    }
    let scene = match load_scene(db, &registry, &path) {
        Ok(s) => s,
        Err(e) => {
            log::error!("{path}: {e}");
            std::process::exit(1);
        }
    };
    log::info!("playing {path}: {} objects", scene.len());

    let title = match (info.title.is_empty(), scripts.project) {
        (false, _) => info.title.clone(),
        (true, Some(name)) => name.to_owned(),
        (true, None) => "Reign".to_owned(),
    };
    let title = match &net {
        Some(n) => format!("{title} - player {}", n.seat + 1),
        None => title,
    };
    // An exported game keeps its icon beside its pack; a project run in
    // place has it in the project folder: the same file name, so either way
    // it is `project_icon` of that folder.
    let icon_dir = match &source {
        Source::Pack(dir) | Source::Project(dir) => dir,
    };
    let icon = Some(crate::icon::window_icon(&crate::icon::project_icon(icon_dir)));
    // `--fullscreen` overrides a game set to start in a window.
    let window = info.window;
    let config = AppConfig {
        title,
        size: (window.width.max(1), window.height.max(1)),
        fullscreen: fullscreen || window.fullscreen,
        exit_after,
        icon,
        ..AppConfig::default()
    };
    let background = info.background;
    reign::app::run(config, move |ctx| {
        if crate::live::no_vsync() {
            ctx.set_vsync(false);
        }
        Player::new(&scripts, scene, background, net)
    });
}
