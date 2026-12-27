//! The editor's view of a project: the [`ReignEngine`] app it hosts.

use std::path::{Path, PathBuf};

use reign::app::winit::event::WindowEvent;
use reign::app::{App, Ctx, TickCtx};
use reign::assets::{AnimationClip, AssetDb, AssetKind, Guid, Handle};
use reign::behaviour::{Behaviours, Schedule};
use reign::core::FxVec2;
use reign::editor::{EditorApp, EditorRequests, PlayMode, SceneView, egui};
use reign::render::{Color, Renderer};
use reign::scene::{ComponentRegistry, ObjectId, Rgba8, Scene, Transform};
use serde::{Deserialize, Serialize};

use crate::audio::Audio;
use crate::code::Code;
use crate::components::{Animator, Camera, Image, NamedClip, SpriteRenderer, TilemapRenderer};
use crate::project_settings::ProjectSettings;
use crate::runtime::{self, Keyboard, Scripts, World, schedule};
use crate::view::{self, Sprites};
use crate::{DB, physics, player, starter};

/// The file that marks a folder as a Reign project (Reign Hub reads it).
pub const PROJECT_FILE: &str = "ReignProject.ron";

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct ProjectFile {
    name: String,
    engine_version: String,
}

pub struct Project {
    pub root: PathBuf,
}

impl Project {
    pub fn assets(&self) -> PathBuf {
        self.root.join("assets")
    }

    pub fn scenes(&self) -> PathBuf {
        self.assets().join("scenes")
    }

    pub fn open(root: PathBuf) -> std::io::Result<Project> {
        let project = Project { root };
        std::fs::create_dir_all(project.scenes())?;
        // Marks the folder as a project for Reign Hub.
        let marker = project.root.join(PROJECT_FILE);
        if !marker.exists() {
            let file = ProjectFile {
                name: project
                    .root
                    .file_name()
                    .map_or_else(|| "Project".to_owned(), |n| n.to_string_lossy().into_owned()),
                engine_version: env!("CARGO_PKG_VERSION").to_owned(),
            };
            let text = ron::ser::to_string_pretty(&file, ron::ser::PrettyConfig::default())
                .map_err(std::io::Error::other)?;
            std::fs::write(&marker, text)?;
        }
        if let Err(e) = starter::install(&project.assets()) {
            log::warn!("couldn't add the built-in assets: {e}");
        }
        // How to work on the project without the window, for AI agents.
        if let Err(e) = reign_build::project::write_agent_guide(&project.root, &project.title()) {
            log::warn!("couldn't write {}: {e}", reign_build::project::AGENT_GUIDE);
        }
        let main = project.scenes().join("main.scene.ron");
        if !main.exists() {
            std::fs::write(&main, new_scene_text().map_err(std::io::Error::other)?)?;
        }
        Ok(project)
    }

    /// The name in `ReignProject.ron`, else the folder's name.
    pub fn title(&self) -> String {
        std::fs::read_to_string(self.root.join(PROJECT_FILE))
            .ok()
            .and_then(|text| ron::from_str::<ProjectFile>(&text).ok())
            .map(|p| p.name)
            .filter(|n| !n.is_empty())
            .or_else(|| self.root.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "Untitled".into())
    }

    /// Renames the game: the name in `ReignProject.ron`, which the hub lists
    /// and the game's window and export are called. The engine version there
    /// is kept. The project's folder and its crate keep their names.
    pub fn set_title(&self, name: &str) -> Result<(), String> {
        crate::settings::check_text("The name", name, false)?;
        let path = self.root.join(PROJECT_FILE);
        let mut file = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| ron::from_str::<ProjectFile>(&text).ok())
            .unwrap_or_else(|| ProjectFile {
                engine_version: env!("CARGO_PKG_VERSION").to_owned(),
                ..ProjectFile::default()
            });
        file.name = name.trim().to_owned();
        let text = ron::ser::to_string_pretty(&file, ron::ser::PrettyConfig::default())
            .map_err(|e| e.to_string())?;
        crate::settings::write_replacing(&path, &text)
    }

    /// The scene the editor opens on: the start scene in Project Settings if
    /// there is one and it's there, else `scenes/main.scene.ron`.
    pub fn start_scene(&self) -> PathBuf {
        let start = crate::settings::Settings::read(&self.root).start_scene;
        let path = self.assets().join(&start);
        if !start.is_empty() && path.is_file() {
            path
        } else {
            self.scenes().join("main.scene.ron")
        }
    }
}

/// What a new scene starts with: a Main Camera.
pub(crate) fn new_scene_text() -> Result<String, String> {
    let mut scene = Scene::new();
    let camera = scene.spawn("Main Camera");
    scene.insert(camera, Camera::default());
    scene.to_ron().map_err(|e| e.to_string())
}

pub struct ReignEngine {
    pub(crate) project: Project,
    pub(crate) registry: ComponentRegistry,
    pub(crate) world: World,
    behaviours: Behaviours<World>,
    schedule: Schedule<World>,
    keyboard: Keyboard,
    audio: Audio,
    /// Whether the last frame was in Play, to hear it stop.
    was_playing: bool,
    /// Playing and not paused: only then may a script lock the cursor.
    unpaused: bool,
    /// A UI button's Quit was clicked while playing: Stop.
    quit_requested: bool,
    code: Code,
    /// The Project Settings dialog.
    settings: ProjectSettings,
    /// From Project Settings: the colour behind the scene, and the
    /// collision layers' names and the tags for the Inspector.
    background: Color,
    layer_names: Vec<String>,
    tag_names: Vec<String>,
    /// The game's window size from Project Settings, for the Game tab.
    window_size: (u32, u32),
    scene_file: Option<PathBuf>,
    sprites: Sprites,
    /// Textures for the Canvas tab's own renderer, which can't share
    /// `sprites`' (each renderer owns its textures).
    ui_sprites: Sprites,
    view_origin: (f32, f32),
    /// The game camera's zoom in that frame.
    view_zoom: f32,
    /// Uploads for the Material tab's preview renderer, apart from the
    /// main renderer's.
    preview: Sprites,
    /// What the Scene view's gizmos show.
    gizmos: crate::gizmos::Options,
    /// The object a 3D handle is dragging, and its transform when it began.
    drag_3d: Option<(ObjectId, crate::scene3d::Transform3D)>,
    /// Mesh triangles for clicking objects in the 3D Scene view.
    pick_meshes: crate::scene3d::PickMeshes,
}

impl ReignEngine {
    /// The transform a 3D handle drag on `object` started from, noted when
    /// it begins.
    fn drag_start_3d(
        &mut self,
        object: ObjectId,
        begin: bool,
    ) -> Option<crate::scene3d::Transform3D> {
        if begin || self.drag_3d.as_ref().is_none_or(|(id, _)| *id != object) {
            let start = self.world.scene.get::<crate::scene3d::Transform3D>(object);
            self.drag_3d = Some((object, start.cloned().unwrap_or_default()));
        }
        self.drag_3d.as_ref().map(|(_, t)| t.clone())
    }

    /// Gives `object` this transform; whether it changed.
    fn set_transform_3d(&mut self, object: ObjectId, t: crate::scene3d::Transform3D) -> bool {
        let scene = &mut self.world.scene;
        if scene.get::<crate::scene3d::Transform3D>(object) == Some(&t) {
            return false;
        }
        scene.insert(object, t);
        true
    }

    /// Takes up what Project Settings say about the editor's views.
    fn use_settings(&mut self, settings: &crate::settings::Settings) {
        self.background = view::background(settings.background);
        self.layer_names = settings.layer_names();
        self.tag_names = settings.tag_names();
        self.window_size = (settings.window.width, settings.window.height);
    }

    pub fn new(project: Project, scripts: Scripts, scene: Option<PathBuf>) -> Self {
        let registry = player::registry(&scripts);
        let behaviours = player::behaviours(&scripts);
        let code = Code::new(project.root.clone(), scripts.project);
        let mut app = ReignEngine {
            project,
            registry,
            world: World::new(Scene::new()),
            behaviours,
            schedule: schedule(),
            keyboard: Keyboard::default(),
            audio: Audio::default(),
            was_playing: false,
            unpaused: false,
            quit_requested: false,
            code,
            settings: ProjectSettings::default(),
            background: view::background(crate::settings::DEFAULT_BACKGROUND),
            layer_names: Vec::new(),
            tag_names: Vec::new(),
            window_size: {
                let w = crate::settings::Window::default();
                (w.width, w.height)
            },
            scene_file: None,
            sprites: Sprites::default(),
            ui_sprites: Sprites::default(),
            view_origin: (0.0, 0.0),
            view_zoom: 1.0,
            preview: Sprites::default(),
            gizmos: crate::gizmos::Options::default(),
            drag_3d: None,
            pick_meshes: crate::scene3d::PickMeshes::default(),
        };
        app.use_settings(&crate::settings::Settings::read(&app.project.root));
        let path = scene.unwrap_or_else(|| app.project.start_scene());
        if let Err(e) = app.open_scene(&path) {
            log::error!("{}: {e}", path.display());
        }
        app
    }

    fn db(&self) -> Option<&'static AssetDb> {
        DB.get()
    }

    /// Green outlines on every collider, in the edit view: whole boxes,
    /// and the outer edges of solid tiles (one-way tops in yellow).
    /// A Tilemap object, its top-left at `at`, drawing (and colliding
    /// with) a new starter map in `assets/tilemaps/`. Without a writable
    /// project the map is left empty for the Inspector.
    fn create_tilemap(&mut self, parent: Option<ObjectId>, at: (i32, i32)) -> ObjectId {
        let tilemap = match self.db().map(crate::tilemap_assets::new_tilemap) {
            Some(Ok(handle)) => handle,
            Some(Err(e)) => {
                log::warn!("couldn't make a tilemap asset: {e}");
                Handle::NONE
            }
            None => Handle::NONE,
        };
        let scene = &mut self.world.scene;
        let id = match parent {
            Some(p) => scene.spawn_child(p, "Tilemap"),
            None => scene.spawn("Tilemap"),
        };
        scene.set_world_position(id, FxVec2::from_px(at.0, at.1));
        scene.insert(id, TilemapRenderer { tilemap, ..TilemapRenderer::default() });
        scene.insert(id, physics::TilemapCollider::default());
        id
    }
}

impl App for ReignEngine {
    fn tick(&mut self, ctx: &mut TickCtx) {
        crate::live::catch_up(&mut self.world, |world, input| {
            runtime::tick(world, input, &self.behaviours, &self.schedule, &self.registry, DB.get());
        });
        let _t = reign::profile::scope("tick");
        let input = match crate::live::input(&self.world) {
            Some(input) => input,
            None => self.keyboard.frame_with_ui(Some(ctx.pads()), &self.world.scene),
        };
        let events = runtime::tick(
            &mut self.world,
            input,
            &self.behaviours,
            &self.schedule,
            &self.registry,
            DB.get(),
        );
        self.quit_requested |= events.contains(&runtime::Event::Quit);
        {
            let _t = reign::profile::scope("audio");
            self.audio.play(events, &self.world, DB.get());
        }
        if crate::live::ticked(&self.world) {
            ctx.exit();
        }
    }

    fn draw(&mut self, r: &mut Renderer, _alpha: f32) {
        self.sprites.note_scene(self.world.scenes_entered());
        self.view_origin = self.sprites.draw_game(r, &self.world.scene, DB.get(), self.background);
        self.view_zoom = crate::view::camera_view(&self.world.scene).1;
    }

    fn mouse_motion(&mut self, _ctx: &mut Ctx, dx: f64, dy: f64) {
        self.keyboard.mouse_motion(dx, dy);
    }

    fn late_update(&mut self, ctx: &mut Ctx, _frame: &reign::app::Frame) {
        ctx.set_cursor_locked(self.unpaused && self.world.cursor_locked());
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
        self.keyboard.event(event);
    }
}

impl EditorApp for ReignEngine {
    type Snapshot = World;

    fn snapshot(&self) -> World {
        self.world.clone()
    }

    fn restore(&mut self, snapshot: World) {
        self.world = snapshot;
    }

    fn set_play_mode(&mut self, mode: PlayMode) {
        self.unpaused = mode == PlayMode::Playing;
        if mode != PlayMode::Playing {
            self.keyboard.clear();
        }
        // Called every frame: silence only when Play ends (pausing lets
        // sounds finish).
        let playing = mode != PlayMode::Edit;
        if self.was_playing && !playing {
            self.audio.stop();
        }
        if self.was_playing != playing {
            // Play and Stop start the scene's particle effects afresh.
            self.sprites.reset_particles();
        }
        self.was_playing = playing;
        self.code.set_mode(mode);
    }

    fn scene(&self) -> Option<&Scene> {
        Some(&self.world.scene)
    }

    fn scene_mut(&mut self) -> Option<&mut Scene> {
        Some(&mut self.world.scene)
    }

    fn can_create_component(&self) -> bool {
        true
    }

    fn create_component(&mut self, name: &str) {
        self.code.open_component_dialog(name);
    }

    fn registry(&self) -> Option<&ComponentRegistry> {
        Some(&self.registry)
    }

    fn scene_path(&self) -> Option<PathBuf> {
        self.scene_file.clone()
    }

    /// Every scene in the project, in any folder.
    fn scene_files(&self) -> Vec<PathBuf> {
        let Some(db) = self.db() else { return Vec::new() };
        let assets = self.project.assets();
        let mut files: Vec<PathBuf> =
            player::scene_paths(db).iter().map(|path| assets.join(path)).collect();
        files.sort();
        files
    }

    fn new_scene_text(&self) -> Option<String> {
        new_scene_text().ok()
    }

    fn tilemap_of(&self, object: ObjectId) -> Option<Guid> {
        let map = self.world.scene.get::<TilemapRenderer>(object)?.tilemap;
        (map != Handle::NONE).then_some(map.guid)
    }

    fn open_scene(&mut self, path: &Path) -> Result<(), String> {
        let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        let scene = Scene::from_ron(&text, &self.registry).map_err(|e| e.to_string())?;
        self.world = World::new(scene);
        self.sprites.reset_particles();
        self.scene_file = Some(path.to_owned());
        Ok(())
    }

    fn view_origin(&self) -> Option<(f32, f32)> {
        Some(self.view_origin)
    }

    fn view_zoom(&self) -> f32 {
        self.view_zoom
    }

    fn game_window_size(&self) -> Option<(u32, u32)> {
        Some(self.window_size)
    }

    fn ui_pick(&self, at: (f32, f32)) -> Option<ObjectId> {
        crate::ui::edit::pick(&self.world.scene, self.window_size, at)
    }

    fn ui_rect(&self, object: ObjectId) -> Option<reign::editor::UiRect> {
        let p = crate::ui::edit::placed(&self.world.scene, self.window_size, object)?;
        Some(reign::editor::UiRect {
            rect: p.rect,
            parent: p.parent,
            anchor_min: p.anchor_min,
            anchor_max: p.anchor_max,
            pivot: p.pivot,
            in_group: p.in_group,
        })
    }

    fn set_ui_rect(&mut self, object: ObjectId, rect: [f32; 4]) -> bool {
        crate::ui::edit::set_rect(&mut self.world.scene, self.window_size, object, rect)
    }

    fn set_ui_anchors(&mut self, object: ObjectId, min: [f32; 2], max: [f32; 2]) -> bool {
        crate::ui::edit::set_anchors(&mut self.world.scene, self.window_size, object, min, max)
    }

    fn ui_canvases(&self) -> Vec<reign::editor::UiCanvas> {
        crate::ui::edit::canvases(&self.world.scene)
            .into_iter()
            .map(|(id, name, [w, h])| reign::editor::UiCanvas {
                id,
                name,
                reference: (u32::from(w), u32::from(h)),
            })
            .collect()
    }

    fn ui_canvas_of(&self, object: ObjectId) -> Option<ObjectId> {
        crate::ui::edit::top_canvas(&self.world.scene, object)
    }

    fn ui_screens(&self, canvas: ObjectId) -> (Vec<ObjectId>, Option<ObjectId>) {
        let scene = &self.world.scene;
        (crate::ui::screens_of(scene, canvas), crate::ui::start_screen(scene, canvas))
    }

    fn ui_design(
        &self,
        canvas: ObjectId,
        screen: (u32, u32),
        showing: Option<ObjectId>,
    ) -> Vec<reign::editor::UiDesignElement> {
        let scene = &self.world.scene;
        crate::ui::edit::design(scene, canvas, screen, showing)
            .into_iter()
            .map(|e| reign::editor::UiDesignElement {
                id: e.id,
                parent: e.parent,
                name: scene
                    .name(e.id)
                    .map_or_else(|| crate::ui::edit::STAND_IN.to_owned(), str::to_owned),
                kind: e.kind.to_owned(),
                rect: e.rect,
                anchor_min: e.anchor_min,
                anchor_max: e.anchor_max,
                pivot: e.pivot,
                in_group: e.in_group,
                screen: e.screen,
            })
            .collect()
    }

    fn draw_ui_design(
        &mut self,
        r: &mut Renderer,
        canvas: ObjectId,
        showing: Option<ObjectId>,
    ) -> bool {
        let Some(db) = DB.get() else { return false };
        self.ui_sprites.draw_ui_design(r, &self.world.scene, db, canvas, showing);
        r.present(Color::rgba8(0, 0, 0, 0));
        true
    }

    fn set_ui_design_rect(
        &mut self,
        canvas: ObjectId,
        screen: (u32, u32),
        showing: Option<ObjectId>,
        object: ObjectId,
        rect: [f32; 4],
    ) -> bool {
        let scene = &mut self.world.scene;
        crate::ui::edit::set_design_rect(scene, canvas, screen, showing, object, rect)
    }

    fn set_ui_design_anchors(
        &mut self,
        canvas: ObjectId,
        screen: (u32, u32),
        showing: Option<ObjectId>,
        object: ObjectId,
        (min, max): ([f32; 2], [f32; 2]),
    ) -> bool {
        let scene = &mut self.world.scene;
        crate::ui::edit::set_design_anchors(scene, canvas, screen, showing, object, min, max)
    }

    fn ui_flow(&self, canvas: ObjectId) -> Vec<reign::editor::UiFlowLink> {
        use crate::ui::edit::FlowTarget as F;
        use reign::editor::UiFlowTarget as T;
        let scene = &self.world.scene;
        crate::ui::edit::flow_links(scene, canvas)
            .into_iter()
            .map(|(button, screen, target)| reign::editor::UiFlowLink {
                button,
                name: scene.name(button).unwrap_or("Button").to_owned(),
                screen,
                target: match target {
                    F::None => T::None,
                    F::Screen(s) => T::Screen(s),
                    F::Back => T::Back,
                    F::Scene(g) => T::Scene(g),
                    F::Quit => T::Quit,
                },
            })
            .collect()
    }

    fn set_ui_flow(&mut self, button: ObjectId, target: reign::editor::UiFlowTarget) -> bool {
        use crate::ui::edit::FlowTarget as F;
        use reign::editor::UiFlowTarget as T;
        let target = match target {
            T::None => F::None,
            T::Screen(s) => F::Screen(s),
            T::Back => F::Back,
            T::Scene(g) => F::Scene(g),
            T::Quit => F::Quit,
        };
        crate::ui::edit::set_flow(&mut self.world.scene, button, target)
    }

    fn set_ui_start_screen(&mut self, screen: ObjectId) -> bool {
        crate::ui::edit::set_start_screen(&mut self.world.scene, screen)
    }

    fn draw_material_preview(
        &mut self,
        r: &mut Renderer,
        material: &reign::assets::Material,
        setup: &reign::editor::PreviewSetup,
    ) -> bool {
        let Some(db) = DB.get() else { return false };
        let cube = setup.shape == reign::editor::PreviewShape::Cube;
        self.preview.draw_material_preview(r, db, material, cube, setup.light_yaw, setup.sky);
        true
    }

    fn draw_scene(&mut self, r: &mut Renderer, view: SceneView) -> bool {
        r.set_draw_scale(view.zoom);
        r.set_offset(-view.origin.0, -view.origin.1);
        self.view_origin = view.origin;
        self.view_zoom = view.zoom;
        if let Some(db) = DB.get() {
            let (w, h) = view.size();
            let seen = [view.origin.0, view.origin.1, w, h];
            self.sprites.note_scene(self.world.scenes_entered());
            // Stopped, things are moved by hand: probes follow. While the
            // game runs (the Scene view shows it live) they're the game's.
            self.sprites.refresh_probes_on_change = !self.was_playing;
            self.sprites.draw_objects(r, &self.world.scene, db, seen, view.camera3d());
            self.sprites.refresh_probes_on_change = false;
            if !view.three_d {
                // Overlay UI where the game shows it, over the camera's view.
                self.sprites.draw_ui_in_scene(r, &self.world.scene, db, self.window_size);
            }
        }
        let (w, h) = view.size();
        let seen = [view.origin.0, view.origin.1, w, h];
        // In 3D the ground grid stands in for the 2D origin and grid.
        let mut options = self.gizmos;
        if view.three_d {
            (options.origin, options.grid) = (false, false);
        }
        let gizmos = crate::gizmos::collect(
            &self.world.scene,
            &self.behaviours,
            DB.get(),
            seen,
            view.selected,
            options,
        );
        crate::gizmos::draw(r, &gizmos, view.zoom);
        if view.three_d && self.gizmos.show {
            let show = crate::scene3d::Gizmos3D {
                // The ground grid goes with the 2D origin's axes or grid.
                grid: self.gizmos.origin || self.gizmos.grid,
                cameras: self.gizmos.cameras,
                lights: self.gizmos.lights,
                colliders: self.gizmos.colliders,
                selected_only: self.gizmos.selected_only,
            };
            let vp = view.orbit.view_projection();
            crate::scene3d::draw_gizmos(r, &vp, &self.world.scene, view.selected, show);
        }
        r.present(self.background);
        true
    }

    fn object_3d(&self, object: ObjectId) -> Option<([f32; 3], f32)> {
        let corners = crate::scene3d::world_box(&self.world.scene, object, DB.get())?;
        Some(crate::scene3d::bounding_sphere_of_box(&corners))
    }

    fn box_3d(&self, object: ObjectId) -> Option<[[f32; 3]; 8]> {
        crate::scene3d::world_box(&self.world.scene, object, DB.get())
    }

    fn move_3d(&mut self, object: ObjectId, begin: bool, offset: [f32; 3]) -> bool {
        let Some(start) = self.drag_start_3d(object, begin) else { return false };
        let moved = crate::scene3d::moved(&self.world.scene, object, &start, offset);
        self.set_transform_3d(object, moved)
    }

    fn rotate_3d(&mut self, object: ObjectId, begin: bool, axis: [f32; 3], radians: f32) -> bool {
        let Some(start) = self.drag_start_3d(object, begin) else { return false };
        let turned = crate::scene3d::turned(&self.world.scene, object, &start, axis, radians);
        self.set_transform_3d(object, turned)
    }

    fn scale_3d(&mut self, object: ObjectId, begin: bool, factors: [f32; 3]) -> bool {
        let Some(start) = self.drag_start_3d(object, begin) else { return false };
        self.set_transform_3d(object, crate::scene3d::scaled(&start, factors))
    }

    fn axes_3d(&self, object: ObjectId) -> Option<[[f32; 3]; 3]> {
        let scene = &self.world.scene;
        crate::scene3d::bounding_sphere(scene, object)?;
        Some(crate::scene3d::world_axes(scene, object))
    }

    fn pick_3d(&mut self, origin: [f32; 3], dir: [f32; 3]) -> Option<Option<ObjectId>> {
        let scene = &self.world.scene;
        Some(crate::scene3d::pick(scene, origin, dir, &mut self.pick_meshes, DB.get()))
    }

    fn scene_view_ui(&mut self, ui: &mut egui::Ui) {
        crate::gizmos::menu(ui, &mut self.gizmos);
    }

    fn input_heard(&mut self, heard: &[reign::editor::Heard]) -> bool {
        self.code.input_heard(heard)
    }

    fn toolbar_ui(&mut self, ui: &mut egui::Ui) -> EditorRequests {
        let scene_file = self.scene_file.clone();
        self.settings.menu(ui);
        if self.settings.is_open() {
            let scenes = DB.get().map(player::scene_paths).unwrap_or_default();
            self.settings.dialog(ui.ctx(), &self.project.root, &scenes);
        }
        if let Some(saved) = self.settings.take_saved() {
            self.use_settings(&saved);
        }
        // Drawn after Project Settings, so it shows on top of it.
        if self.settings.take_edit_input() {
            self.code.open_input_dialog();
        }
        let mut asked = self.code.toolbar_ui(ui, scene_file.as_deref());
        asked.stop_play |= std::mem::take(&mut self.quit_requested);
        asked
    }

    fn take_window_icon(&mut self) -> Option<reign::assets::RgbaImage> {
        self.settings.take_new_icon()
    }

    fn take_window_title(&mut self) -> Option<String> {
        self.settings.take_new_title()
    }

    fn layer_names(&self) -> Vec<String> {
        self.layer_names.clone()
    }

    fn tag_names(&self) -> Vec<String> {
        self.tag_names.clone()
    }

    fn add_tag(&mut self, tag: &str) -> Result<(), String> {
        let root = &self.project.root;
        let mut settings = crate::settings::Settings::load(root)?;
        if settings.add_tag(tag)? {
            settings.save(root)?;
        }
        self.use_settings(&settings);
        Ok(())
    }

    fn debug_ui(&mut self, _ctx: &mut Ctx, ui: &mut egui::Ui) {
        ui.label(format!("Project: {}", self.project.root.display()));
        ui.label(format!("Objects: {}", self.world.scene.len()));
        ui.weak("Gizmos are in the Scene view's strip: Gizmos ▾");
    }

    fn assets(&self) -> Option<&'static AssetDb> {
        self.db()
    }

    fn create_items(&self) -> Vec<String> {
        let mut items = vec!["Camera".to_owned(), "2D Object/Sprite".to_owned()];
        items.extend(starter::SHAPES.iter().map(|s| format!("2D Object/Sprites/{}", s.name)));
        items.push("2D Object/Physics/Dynamic Box".to_owned());
        items.push("2D Object/Physics/Static Platform".to_owned());
        items.push("2D Object/Tilemap".to_owned());
        items.push("2D Object/Text".to_owned());
        items.push("2D Object/Grass".to_owned());
        items.extend(crate::ui::edit::CREATE_ITEMS.iter().map(|&i| i.to_owned()));
        items.extend(crate::scene3d::CREATE_ITEMS.iter().map(|&i| i.to_owned()));
        items
    }

    fn create(&mut self, item: &str, parent: Option<ObjectId>, at: (i32, i32)) -> Option<ObjectId> {
        if item == "2D Object/Tilemap" {
            return Some(self.create_tilemap(parent, at));
        }
        if let Some(id) = crate::ui::edit::create(&mut self.world.scene, item, parent) {
            return Some(id);
        }
        if let Some(id) = crate::scene3d::create(&mut self.world.scene, item, parent) {
            // Where to find it in the 2D Scene view; 3D ignores it.
            self.world.scene.set_world_position(id, FxVec2::from_px(at.0, at.1));
            return Some(id);
        }
        if item == "2D Object/Grass" {
            let scene = &mut self.world.scene;
            let id = match parent {
                Some(p) => scene.spawn_child(p, "Grass"),
                None => scene.spawn("Grass"),
            };
            scene.set_world_position(id, FxVec2::from_px(at.0, at.1));
            scene.insert(id, crate::Foliage2D::default());
            return Some(id);
        }
        if item == "2D Object/Text" {
            let scene = &mut self.world.scene;
            let id = match parent {
                Some(p) => scene.spawn_child(p, "Text"),
                None => scene.spawn("Text"),
            };
            scene.set_world_position(id, FxVec2::from_px(at.0, at.1));
            scene.insert(id, crate::components::Text::default());
            return Some(id);
        }
        let shape_renderer =
            |shape: &starter::Shape, size: [u16; 2], color: Rgba8| SpriteRenderer {
                sheet: starter::shapes_sheet(),
                sprite: shape.sprite.to_owned(),
                size,
                color,
            };
        let square = starter::shape("Square")?;
        let (renderer, collider, body) = match item {
            "Camera" => (None, false, false),
            "2D Object/Sprite" => (Some(SpriteRenderer::default()), false, false),
            "2D Object/Physics/Dynamic Box" => {
                (Some(shape_renderer(square, [24, 24], Rgba8::rgb(228, 46, 52))), true, true)
            }
            "2D Object/Physics/Static Platform" => {
                (Some(shape_renderer(square, [192, 16], Rgba8::rgb(120, 110, 112))), true, false)
            }
            _ => {
                let shape = item.strip_prefix("2D Object/Sprites/").and_then(starter::shape)?;
                (
                    Some(shape_renderer(shape, shape.size.map(|v| v as u16), Rgba8::WHITE)),
                    false,
                    false,
                )
            }
        };
        let name = item.rsplit('/').next().unwrap_or(item);
        let scene = &mut self.world.scene;
        let id = match parent {
            Some(p) => scene.spawn_child(p, name),
            None => scene.spawn(name),
        };
        scene.set_world_position(id, FxVec2::from_px(at.0, at.1));
        match renderer {
            Some(sr) => {
                scene.insert(id, sr);
            }
            None => {
                scene.insert(id, Camera::default());
            }
        }
        if collider {
            scene.insert(id, physics::BoxCollider::default());
        }
        if body {
            scene.insert(id, physics::Rigidbody::default());
        }
        Some(id)
    }

    fn create_from_asset(
        &mut self,
        asset: Guid,
        sprite: Option<&str>,
        at: (i32, i32),
    ) -> Option<ObjectId> {
        let db = self.db()?;
        object_from_asset(&mut self.world.scene, db, asset, sprite, at)
    }
}

/// What dropping an asset into the view makes, at `at`: an `Image` for a
/// texture, a `SpriteRenderer` for a sprite sheet's sprite, and for an
/// animation clip a `SpriteRenderer` on its sheet with an `Animator`
/// playing it (also listed by name for `ctx.play_animation`). A 3D model
/// (`.obj`, `.gltf`, `.glb`, `.fbx`) makes a `Transform3D` at the origin and
/// a `MeshRenderer` drawing it, plus an `Animator3D` playing its first clip
/// when it has animations. `None` for other assets.
pub(crate) fn object_from_asset(
    scene: &mut Scene,
    db: &AssetDb,
    asset: Guid,
    sprite: Option<&str>,
    at: (i32, i32),
) -> Option<ObjectId> {
    let path = db.path(asset)?;
    let name = Path::new(&path)
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.split('.').next().unwrap_or(n).to_owned())
        .unwrap_or_else(|| "Object".into());
    let kind = db.kind(asset)?;
    if kind == AssetKind::Mesh {
        use crate::scene3d::{Animator3D, MeshRenderer, Transform3D};
        let mesh: Handle<reign::assets::Mesh> = Handle::new(asset);
        // A model that won't load still makes its object, so the error
        // shows where it is drawn; it just gets no Animator3D.
        let clip = db.load(mesh).ok().and_then(|m| m.animations.first().map(|a| a.name.clone()));
        let id = scene.spawn(name);
        scene.insert(id, Transform3D::default());
        scene.insert(id, MeshRenderer { mesh, ..Default::default() });
        if let Some(clip) = clip {
            scene.insert(id, Animator3D { clip, ..Default::default() });
        }
        return Some(id);
    }
    if !matches!(kind, AssetKind::Texture | AssetKind::SpriteSheet | AssetKind::AnimationClip) {
        return None;
    }
    let id = scene.spawn(sprite.map(str::to_owned).unwrap_or_else(|| name.clone()));
    *scene.transform_mut(id)? = Transform::at_px(at.0, at.1);
    match kind {
        AssetKind::Texture => {
            scene.insert(id, Image { texture: Handle::new(asset) });
        }
        AssetKind::SpriteSheet => {
            let sprite = sprite.unwrap_or_default().to_owned();
            scene.insert(
                id,
                SpriteRenderer { sheet: Handle::new(asset), sprite, ..Default::default() },
            );
        }
        _ => {
            let clip: Handle<AnimationClip> = Handle::new(asset);
            let sheet = db.load(clip).map(|c| c.sheet).unwrap_or(Handle::NONE);
            scene.insert(id, SpriteRenderer { sheet, ..Default::default() });
            let named = NamedClip { name, clip };
            scene.insert(id, Animator { clip, clips: vec![named], ..Default::default() });
        }
    }
    Some(id)
}
