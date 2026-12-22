//! The editor window: the event loop, input routing between egui and the
//! game, the docked panels, and drawing egui over the window.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Color32, Rect, Sense, Stroke, Vec2};
use egui_dock::{DockArea, DockState, TabViewer};
use reign_app::winit::application::ApplicationHandler;
use reign_app::winit::event::{DeviceEvent, DeviceId, ElementState, WindowEvent};
use reign_app::winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use reign_app::winit::keyboard::{KeyCode, PhysicalKey};
use reign_app::winit::window::{Fullscreen, Icon, Window, WindowId};
use reign_app::{Ctx, Frame, Pads, TickCtx};
use reign_core::checksum;
use reign_render::{Renderer, VIEW_HEIGHT, VIEW_WIDTH, view_scale, wgpu};
use reign_scene::{ComponentRegistry, ObjectId, Scene};

use crate::anim_editor::AnimEditor;
use crate::assets_ui::{self, AssetDrag, Open, ProjectState};
use crate::console::{ConsoleBuffer, init_logger};
use crate::create::{self, CreateRequest};
use crate::game_view::{self, FrameRate};
use crate::gizmo::{self, Drag, ViewMap};
use crate::hierarchy::{HierarchyState, Rename};
use crate::history::History;
use crate::layout::{self, Tab};
use crate::lighting_editor::LightingEditor;
use crate::particle_editor::ParticleEditor;
use crate::play::{PlayControl, PlayMode, TIME_SCALES};
use crate::prefab_ui;
use crate::scenes::{self, Answer, NewScene, SaveChoice, Switch};
use crate::slicer::Slicer;
use crate::tilemap_painter::TilemapPainter;
use crate::{EditorApp, EditorConfig, Heard, SceneView, StartOptions, hierarchy, inspector};

/// The tint the editor takes on during a run, like Unity's play-mode tint.
const PLAY_TINT: Color32 = Color32::from_rgb(70, 110, 170);
/// The Game tab's outline while paused.
const PAUSE_TINT: Color32 = Color32::from_rgb(190, 130, 40);

pub(crate) fn run<A, F>(config: EditorConfig, options: StartOptions, make: F)
where
    A: EditorApp,
    F: FnOnce(&mut Ctx) -> A,
{
    let event_loop = EventLoop::new().expect("create event loop");
    event_loop.set_control_flow(ControlFlow::Poll);
    let mut editor = Editor { config, options, make: Some(make), session: None };
    event_loop.run_app(&mut editor).expect("run event loop");
}

struct Editor<A: EditorApp, F> {
    config: EditorConfig,
    options: StartOptions,
    make: Option<F>,
    session: Option<Session<A>>,
}

/// Seconds the Scene view takes to glide to a framed object or a view.
const VIEW_GLIDE: f32 = 0.3;

/// Editor state the panels read and write, apart from the app.
struct Panels {
    selected: Option<ObjectId>,
    /// A Scene-view move in progress.
    drag: Option<Drag>,
    /// A UI element's move, resize or anchor drag in the Scene view.
    ui_drag: Option<crate::rect_tool::RectDrag>,
    /// The Canvas tab's state.
    canvas: crate::canvas_tab::CanvasTab,
    /// Open the Canvas tab after this frame's UI.
    open_canvas_tab: bool,
    /// How the last frame mapped onto the Scene view.
    view_map: Option<ViewMap>,
    scene_camera: Option<SceneView>,
    drawn_scene: Option<SceneView>,
    /// The Scene view's 3D mode: the mouse moves its orbit camera, and 3D
    /// is drawn through it. Kept through Reset view.
    scene_3d: bool,
    /// Which handles the 3D mode shows on the selection.
    tool_3d: crate::Tool3D,
    /// Whether the move and rotate handles follow the world's axes or the
    /// selection's own.
    handle_space: crate::HandleSpace,
    /// A 3D handle being dragged.
    handle_drag: Option<crate::handles3d::HandleDrag>,
    /// What the edit this frame was, for its undo step.
    edit_label: Option<String>,
    /// The app's Create menu items, read each frame.
    create_items: Vec<String>,
    /// An object a Create menu or shortcut asked for this frame.
    create: Option<CreateRequest>,
    /// The Hierarchy's rename box and search.
    hierarchy: HierarchyState,
    /// The Scene view gliding from one camera to another (framing an
    /// object, the axis gizmo), and when it began.
    view_anim: Option<(SceneView, SceneView, Instant)>,
    /// The right mouse button is held on the 3D Scene view: the mouse
    /// looks and WASD/QE fly, with the cursor locked.
    flying: bool,
    /// Mouse motion while flying, not yet turned into looking.
    fly_look: (f32, f32),
    /// Flying speed in units per second (scroll while flying), how long
    /// a fly key has been held (it speeds up), and when the speed last
    /// changed, for its label.
    fly_speed: f32,
    fly_held: f32,
    fly_speed_shown: Option<Instant>,
    /// Objects copied with Ctrl/Cmd+C: a snapshot of their scene (cheap,
    /// its storages are shared) and the one copied, with its children.
    clipboard: Option<(reign_scene::Scene, ObjectId)>,
    /// The New Scene box, while open.
    new_scene: Option<NewScene>,
    /// A scene to open or make once "Save changes?" is answered, and the
    /// answer when it comes.
    pending_switch: Option<Switch>,
    switch_answer: Option<Answer<SaveChoice>>,
    /// The Tilemap tab was drawn this frame, and last frame: switching to
    /// it opens the scene's tilemap.
    tilemap_visible: bool,
    tilemap_was_visible: bool,
    /// The last thing the editor did, shown in the toolbar.
    status: Option<String>,
    /// Ctrl (Cmd on macOS) is held.
    command: bool,
    /// The Game view fills a borderless fullscreen window (F11 or the
    /// toolbar's Fullscreen button): no toolbar, no other panels.
    game_fullscreen: bool,
    /// When fullscreen began, for the exit hint shown at its start.
    fullscreen_since: Option<Instant>,
    /// The Game view fills its space even where no whole-number scale fits
    /// (the toolbar's Fill), at the cost of slightly uneven pixels.
    fill_view: bool,
    /// The space the Scene and Game tabs had when last shown, in points;
    /// sizes their frames.
    scene_space: Option<Rect>,
    game_space: Option<Rect>,
    /// Where each tab's frame was shown last frame, in points (`None` when
    /// the tab wasn't shown), and inside the Game tab's, where the game's
    /// own view lies (its letterboxing aside).
    scene_image: Option<Rect>,
    game_image: Option<Rect>,
    game_view: Option<Rect>,
    /// Which of the two was clicked last. The game has the keyboard while
    /// its tab has the focus.
    scene_focused: bool,
    game_focused: bool,
    /// The Scene and Game tabs were shown last frame (only shown views are
    /// drawn), and this frame, being found.
    scene_shown: bool,
    game_shown: bool,
    scene_shown_now: bool,
    game_shown_now: bool,
    /// The Game tab's strip: aspect, scale, Maximize on Play, stats.
    game_options: game_view::Options,
    /// The Game tab fills the editor below the toolbar (Maximize on Play)
    /// until Stop.
    maximized: bool,
    /// For the Game tab's stats: frames a second, and ticks this run.
    frame_rate: FrameRate,
    run_ticks: u64,
    /// The cursor, in physical window pixels.
    cursor: Option<(f32, f32)>,
    console: ConsoleBuffer,
    /// Shown levels, by `log::Level as usize - 1`.
    levels: [bool; 5],
    project: ProjectState,
    painter: TilemapPainter,
    slicer: Slicer,
    anim: AnimEditor,
    particles: ParticleEditor,
    material: crate::material_editor::MaterialEditor,
    lighting: LightingEditor,
    /// The Inspector shows the selected asset rather than the object.
    inspect_asset: bool,
    /// The asset tool under the pointer last frame (it gets Ctrl+Z), and
    /// this frame's, being found.
    tool_hover: Option<Tab>,
    tool_hover_now: Option<Tab>,
    /// What the Inspector's prefab buttons asked for this frame.
    prefab_action: Option<inspector::PrefabAction>,
    /// The Prefab Mode bar's buttons: back to the scene, save.
    prefab_back: bool,
    prefab_save: bool,
    /// Prefab Mode saves the prefab after each change (the bar's Auto
    /// Save). For the whole session, like Unity's.
    prefab_auto_save: bool,
    /// The app couldn't draw the prefab through the editor camera
    /// (`EditorApp::draw_scene` returned false), so the Scene tab says so.
    prefab_undrawn: bool,
}

impl Panels {
    /// Switches between the full editor and the Game view alone.
    fn toggle_fullscreen(&mut self) {
        self.game_fullscreen = !self.game_fullscreen;
        self.fullscreen_since = self.game_fullscreen.then(Instant::now);
    }

    /// The game's view inside the Game tab in physical window pixels: x,
    /// y, width, height. The game reads its mouse by it.
    fn game_rect_px(&self, ppp: f32) -> Option<[f32; 4]> {
        self.game_view.map(|r| [r.min.x * ppp, r.min.y * ppp, r.width() * ppp, r.height() * ppp])
    }

    fn cursor_over(&self, rect: Option<Rect>, ppp: f32) -> bool {
        let (Some((x, y)), Some(r)) = (self.cursor, rect) else { return false };
        r.contains(egui::pos2(x / ppp, y / ppp))
    }

    fn cursor_over_game(&self, ppp: f32) -> bool {
        self.cursor_over(self.game_image, ppp)
    }

    fn cursor_over_scene(&self, ppp: f32) -> bool {
        self.cursor_over(self.scene_image, ppp)
    }

    /// Whether the game gets input now (see [`game_view::game_gets_input`]).
    fn game_input(&self, playing: bool, ppp: f32) -> bool {
        game_view::game_gets_input(
            playing,
            self.game_focused,
            self.cursor_over_game(ppp),
            self.cursor_over_scene(ppp),
        )
    }
}

/// A frame the renderer draws one of the views into, and egui's texture
/// for it.
struct ViewTarget {
    id: egui::TextureId,
    offscreen: reign_render::Offscreen,
    /// Sampled smoothly: it's shown at another size.
    smooth: bool,
}

impl ViewTarget {
    fn texture(&self) -> (egui::TextureId, (u32, u32)) {
        (self.id, self.offscreen.size)
    }
}

struct Session<A: EditorApp> {
    app: A,
    window: Arc<Window>,
    renderer: Renderer,
    pads: Pads,
    play: PlayControl<A::Snapshot>,
    started: Instant,
    last_frame: Instant,
    egui: egui::Context,
    egui_winit: egui_winit::State,
    egui_wgpu: egui_wgpu::Renderer,
    /// The frames the Scene and Game tabs show.
    scene_target: Option<ViewTarget>,
    game_target: Option<ViewTarget>,
    /// The play mode last frame, to notice Play and Stop, and what Play
    /// put behind the Game tab, for Stop to bring back.
    last_mode: PlayMode,
    front: Option<layout::Front>,
    /// The Material tab's preview: a renderer of its own on the same GPU
    /// and its frame's texture in egui. `None` until first wanted, and for
    /// good once the app says it can't draw one.
    material_preview: Option<(Renderer, egui::TextureId)>,
    material_preview_unsupported: bool,
    /// The Canvas tab's design: its own renderer on the same GPU (so its
    /// size never resizes the views' frames), its texture and size.
    canvas_design: Option<(Renderer, egui::TextureId, (u32, u32))>,
    /// The fullscreen state last given to the window, and when.
    fullscreen_applied: bool,
    fullscreen_applied_at: Instant,
    dock: DockState<Tab>,
    /// Where the dock's layout is saved, the text last saved (or loaded),
    /// and when it was last compared.
    layout_file: Option<PathBuf>,
    layout_text: String,
    layout_checked: Instant,
    panels: Panels,
    history: History,
    /// The edit-mode history, kept aside during a run.
    stashed_history: Option<History>,
    /// The scene before the edit in progress (a drag), until it ends.
    edit_base: Option<Scene>,
    /// A hash of the scene file's text when last saved or opened; `None`
    /// until the next frame takes it.
    saved: Option<u64>,
    /// The scene the dirty flag was last worked out for, and the flag.
    dirty_cache: Option<(Scene, bool)>,
    /// Unsaved changes when the run began (the title keeps them).
    dirty_at_play: bool,
    /// The configured title, and the title as last shown.
    base_title: String,
    title: String,
    /// Parsed prefabs, with the app's component types.
    prefabs: Option<reign_assets::Prefabs>,
    /// Editing a prefab on its own, with the scene set aside.
    prefab_mode: Option<prefab_ui::PrefabMode>,
    /// Prefab Mode swapped the scene this frame: not an edit.
    swapped: bool,
    /// Keys pressed since the last frame, for [`EditorApp::input_heard`].
    heard_keys: Vec<Heard>,
}

/// What the toolbar and shortcuts asked for this frame.
#[derive(Default)]
struct Requests {
    undo: bool,
    redo: bool,
    save: bool,
    open: Option<PathBuf>,
    /// Make a scene file here and open it.
    new_scene: Option<PathBuf>,
    /// Play started or a run ended: the scene changed, but not by an edit.
    run_changed: bool,
    /// The app asked to close the editor.
    quit: bool,
}

impl<A: EditorApp, F: FnOnce(&mut Ctx) -> A> ApplicationHandler for Editor<A, F> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let Some(make) = self.make.take() else { return };
        let console = init_logger();
        let (window, mut renderer) = reign_app::open_window(event_loop, &self.config.app);
        let pads = Pads::new();
        let mut app = make(&mut Ctx::hosted(&window, &mut renderer, &pads, event_loop, None));
        let mut play = PlayControl::new(self.config.app.tick_hz);
        if self.options.no_vsync {
            renderer.set_vsync(false);
        }
        if self.config.start_playing {
            play.play(|| app.snapshot());
        }
        app.set_play_mode(play.mode());

        let egui = egui::Context::default();
        crate::theme::apply(&egui);
        let egui_winit = egui_winit::State::new(
            egui.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            None,
            Some(renderer.device().limits().max_texture_dimension_2d as usize),
        );
        let egui_wgpu = egui_wgpu::Renderer::new(
            renderer.device(),
            renderer.surface_format(),
            egui_wgpu::RendererOptions::default(),
        );

        // Saved per project, next to its assets folder.
        let layout_file = app
            .assets()
            .and_then(|db| db.root())
            .and_then(|assets| assets.parent())
            .map(layout::layout_file);
        let dock = layout::load(layout_file.as_deref());

        let now = Instant::now();
        let registry_for_prefabs = app.registry().cloned().map(reign_assets::Prefabs::new);
        log::info!("editor ready: edit mode, press Play to run");
        self.session = Some(Session {
            app,
            window,
            renderer,
            pads,
            play,
            started: now,
            last_frame: now,
            egui,
            egui_winit,
            egui_wgpu,
            scene_target: None,
            game_target: None,
            last_mode: PlayMode::Edit,
            front: None,
            material_preview: None,
            material_preview_unsupported: false,
            canvas_design: None,
            // The window itself opens fullscreen then.
            fullscreen_applied: self.options.game_fullscreen,
            fullscreen_applied_at: Instant::now(),
            dock,
            layout_file,
            // Written out at the first check, so a file the load cleaned
            // up (unknown tabs dropped) is replaced.
            layout_text: String::new(),
            layout_checked: now,
            panels: Panels {
                selected: None,
                drag: None,
                ui_drag: None,
                canvas: Default::default(),
                open_canvas_tab: false,
                view_map: None,
                scene_camera: None,
                drawn_scene: None,
                scene_3d: false,
                tool_3d: crate::Tool3D::Move,
                handle_space: crate::HandleSpace::Global,
                handle_drag: None,
                edit_label: None,
                create_items: Vec::new(),
                create: None,
                hierarchy: HierarchyState::default(),
                view_anim: None,
                flying: false,
                fly_look: (0.0, 0.0),
                fly_speed: 8.0,
                fly_held: 0.0,
                fly_speed_shown: None,
                clipboard: None,
                new_scene: None,
                pending_switch: None,
                switch_answer: None,
                tilemap_visible: false,
                tilemap_was_visible: false,
                status: None,
                command: false,
                game_fullscreen: self.options.game_fullscreen,
                fullscreen_since: None,
                fill_view: false,
                scene_space: None,
                game_space: None,
                scene_image: None,
                game_image: None,
                game_view: None,
                scene_focused: false,
                game_focused: false,
                // Until the first frame says, both are drawn.
                scene_shown: true,
                game_shown: true,
                scene_shown_now: false,
                game_shown_now: false,
                game_options: game_view::Options::default(),
                maximized: false,
                frame_rate: FrameRate::default(),
                run_ticks: 0,
                cursor: None,
                console,
                levels: [true, true, true, false, false],
                project: ProjectState::default(),
                painter: TilemapPainter::default(),
                slicer: Slicer::default(),
                anim: AnimEditor::default(),
                particles: ParticleEditor::default(),
                material: crate::material_editor::MaterialEditor::default(),
                lighting: LightingEditor::default(),
                inspect_asset: false,
                tool_hover: None,
                tool_hover_now: None,
                prefab_action: None,
                prefab_back: false,
                prefab_save: false,
                prefab_auto_save: true,
                prefab_undrawn: false,
            },
            prefabs: registry_for_prefabs,
            prefab_mode: None,
            swapped: false,
            heard_keys: Vec::new(),
            history: History::default(),
            stashed_history: None,
            edit_base: None,
            saved: None,
            dirty_cache: None,
            dirty_at_play: false,
            base_title: self.config.app.title.clone(),
            title: self.config.app.title.clone(),
        });
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let Some(s) = self.session.as_mut() else { return };
        match &event {
            WindowEvent::RedrawRequested => return s.frame(event_loop),
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => s.renderer.resize(size.width, size.height),
            _ => {}
        }
        let (to_egui, to_game) = s.route(&event);
        // Heard wherever it went; F11 (which went nowhere) is the editor's.
        if let WindowEvent::KeyboardInput { event, .. } = &event
            && event.state == ElementState::Pressed
            && !event.repeat
            && (to_egui || to_game)
            && let PhysicalKey::Code(code) = event.physical_key
        {
            s.heard_keys.push(Heard::Key(code));
        }
        if to_egui {
            let _ = s.egui_winit.on_window_event(&s.window, &event);
        }
        if to_game {
            let view = s.panels.game_rect_px(s.egui.pixels_per_point());
            let mut ctx = Ctx::hosted(&s.window, &mut s.renderer, &s.pads, event_loop, view);
            s.app.event(&mut ctx, &event);
        }
    }

    fn device_event(&mut self, event_loop: &ActiveEventLoop, _id: DeviceId, event: DeviceEvent) {
        let Some(s) = self.session.as_mut() else { return };
        // Flying round the Scene view looks with the raw motion, since the
        // cursor is locked in place.
        if let DeviceEvent::MouseMotion { delta: (dx, dy) } = event
            && s.panels.flying
        {
            s.panels.fly_look.0 += dx as f32;
            s.panels.fly_look.1 += dy as f32;
            return;
        }
        // Mouse look belongs to the game only while it plays and has the
        // Game view's focus (a click there gives it).
        if let DeviceEvent::MouseMotion { delta: (dx, dy) } = event
            && s.play.mode() == PlayMode::Playing
            && s.panels.game_focused
        {
            let view = s.panels.game_rect_px(s.egui.pixels_per_point());
            let mut ctx = Ctx::hosted(&s.window, &mut s.renderer, &s.pads, event_loop, view);
            s.app.mouse_motion(&mut ctx, dx, dy);
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(s) = self.session.as_mut() {
            s.save_layout(true);
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let Some(s) = &self.session else { return };
        if self.config.app.exit_after.is_some_and(|limit| s.started.elapsed() >= limit) {
            event_loop.exit();
            return;
        }
        // A game can lock the cursor only while it plays with the focus;
        // the Scene view locks it while flying.
        if s.panels.flying {
            reign_app::set_cursor_locked(&s.window, true);
        } else if s.play.mode() != PlayMode::Playing || !s.panels.game_focused {
            reign_app::set_cursor_locked(&s.window, false);
        }
        event_loop.set_control_flow(ControlFlow::Poll);
        s.window.request_redraw();
    }
}

impl<A: EditorApp> Session<A> {
    /// Who gets `event`: egui, the game, or both. The game gets input only
    /// while the Game view is hovered or focused; releases always reach it,
    /// so nothing stays held after the cursor leaves.
    fn route(&mut self, event: &WindowEvent) -> (bool, bool) {
        let ppp = self.egui.pixels_per_point();
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                self.panels.cursor = Some((position.x as f32, position.y as f32));
                (true, true)
            }
            WindowEvent::CursorLeft { .. } => {
                self.panels.cursor = None;
                (true, true)
            }
            WindowEvent::ModifiersChanged(m) => {
                let state = m.state();
                self.panels.command =
                    if cfg!(target_os = "macos") { state.super_key() } else { state.control_key() };
                (true, true)
            }
            WindowEvent::MouseInput { state: ElementState::Pressed, .. } => {
                let over = self.panels.cursor_over_game(ppp);
                self.panels.game_focused = over;
                self.panels.scene_focused = self.panels.cursor_over_scene(ppp);
                // Clicks in the Game tab are the game's while it plays;
                // clicks in the Scene tab are always the editor's.
                (true, over && self.play.mode() == PlayMode::Playing)
            }
            WindowEvent::MouseInput { state: ElementState::Released, .. } => (true, true),
            WindowEvent::MouseWheel { .. } => {
                let over = self.panels.cursor_over_game(ppp);
                (
                    !over || self.play.mode() != PlayMode::Playing,
                    over && self.play.mode() == PlayMode::Playing,
                )
            }
            WindowEvent::KeyboardInput { event, .. } => {
                // Escape hands the cursor back: the Game view loses focus
                // (which unlocks it) until it's clicked again.
                if event.state == ElementState::Pressed
                    && event.physical_key == PhysicalKey::Code(KeyCode::Escape)
                    && self.play.mode() == PlayMode::Playing
                    && self.panels.game_focused
                {
                    self.panels.game_focused = false;
                }
                let state = KeyState {
                    pressed: event.state == ElementState::Pressed,
                    repeat: event.repeat,
                    command: self.panels.command,
                    game_has_keyboard: self
                        .panels
                        .game_input(self.play.mode() == PlayMode::Playing, ppp)
                        && !self.egui.egui_wants_keyboard_input(),
                };
                match route_key(event.physical_key, state) {
                    KeyRoute::ToggleFullscreen => {
                        self.panels.toggle_fullscreen();
                        (false, false)
                    }
                    KeyRoute::To { egui, game } => (egui, game),
                }
            }
            WindowEvent::Ime(_) => (true, false),
            _ => (true, true),
        }
    }

    fn frame(&mut self, event_loop: &ActiveEventLoop) {
        reign_profile::frame();
        let _t = reign_profile::scope("frame");
        let now = Instant::now();
        let elapsed = now - self.last_frame;
        let dt = elapsed.as_secs_f32().min(0.1);
        self.last_frame = now;
        // The window follows the Game view's fullscreen state when that
        // changes, and the state follows the window when the user leaves
        // fullscreen another way (macOS's green button, Ctrl+Cmd+F).
        let sync = fullscreen_sync(
            self.panels.game_fullscreen,
            self.fullscreen_applied,
            self.window.fullscreen().is_some(),
            self.fullscreen_applied_at.elapsed(),
        );
        match sync {
            FullscreenSync::Apply(on) => {
                self.window.set_fullscreen(on.then_some(Fullscreen::Borderless(None)));
                self.fullscreen_applied = on;
                self.fullscreen_applied_at = Instant::now();
            }
            FullscreenSync::UserLeft => {
                log::info!("the window left fullscreen: the Game view follows");
                self.panels.game_fullscreen = false;
                self.panels.fullscreen_since = None;
                self.fullscreen_applied = false;
            }
            FullscreenSync::Nothing => {}
        }
        self.reload_assets(event_loop);
        self.app.set_play_mode(self.play.mode());

        let ppp = self.egui.pixels_per_point();
        let game_input = self.panels.game_input(self.play.mode() == PlayMode::Playing, ppp);
        self.pads.set_enabled(game_input);
        self.panels.frame_rate.add(elapsed.as_secs_f32());
        let pads = self.pads.poll(dt);
        let mut heard = std::mem::take(&mut self.heard_keys);
        heard.extend(pads.heard.iter().copied().map(Heard::Pad));
        let keys_taken = self.app.input_heard(&heard);
        if self.prefab_mode.is_some()
            && let Some(snapshot) = self.play.stop()
        {
            // The game can't run on a prefab: Play waits for the scene.
            self.app.restore(snapshot);
            self.panels.status = Some("Leave Prefab Mode to play".into());
        }
        let ticks = self.play.advance(elapsed);
        self.panels.run_ticks =
            if self.play.in_run() { self.panels.run_ticks + u64::from(ticks) } else { 0 };
        if self.play.mode() == PlayMode::Playing || ticks > 0 {
            // A step is one tick's worth of time for the game's real-time
            // parts too (menus, fades).
            let dt = if self.play.mode() == PlayMode::Playing {
                dt
            } else {
                self.play.tick_duration().as_secs_f32()
            };
            let frame = Frame { dt, ticks, pads };
            let view = self.panels.game_rect_px(ppp);
            let mut ctx =
                Ctx::hosted(&self.window, &mut self.renderer, &self.pads, event_loop, view);
            self.app.update(&mut ctx, &frame);
            reign_profile::count("ticks", f64::from(ticks));
            for index in 0..ticks {
                self.app.tick(&mut TickCtx::hosted(&self.pads, event_loop, index, ticks));
            }
            let mut ctx =
                Ctx::hosted(&self.window, &mut self.renderer, &self.pads, event_loop, view);
            self.app.late_update(&mut ctx, &frame);
        }
        // In Prefab Mode the scene holds a prefab, not the game's content:
        // only the Scene tab draws it, through the editor camera. Outside
        // state isn't synced in: it's the game's, and would land in the
        // prefab.
        self.draw_views();
        if self.prefab_mode.is_none() {
            // Bring outside state into the scene, and note it before the UI.
            self.app.sync_scene();
        }
        let base = self.app.scene().cloned();
        if self.saved.is_none() {
            self.saved = base.as_ref().map(saved_text_hash);
            self.dirty_cache = None;
        }
        if let Some(scene) = &base
            && self.panels.selected.is_some_and(|s| !scene.contains(s))
        {
            self.panels.selected = None;
        }
        let dirty = if self.play.in_run() { self.dirty_at_play } else { self.dirty(&base) };
        self.update_title(dirty);

        // The editor UI, over the whole window.
        self.panels.tool_hover = self.panels.tool_hover_now.take();
        self.panels.tilemap_was_visible = std::mem::take(&mut self.panels.tilemap_visible);
        // Set again if the Scene and Game tabs are shown; a hidden view
        // takes no input and isn't drawn.
        self.panels.scene_image = None;
        self.panels.game_image = None;
        self.panels.game_view = None;
        self.panels.scene_shown_now = false;
        self.panels.game_shown_now = false;
        let selected_before = (self.panels.selected, self.panels.project.selected);
        let assets = self.app.assets();
        let mut input = self.egui_winit.take_egui_input(&self.window);
        if keys_taken {
            input.events.retain(|e| !is_key_press(e));
        }
        let dropped: Vec<PathBuf> =
            input.dropped_files.iter().map(|file| file.path().to_owned()).collect();
        let registry = self.app.registry().cloned();
        self.panels.create_items = self.app.create_items();
        let mut requests = Requests::default();
        let Session {
            app,
            window,
            renderer,
            pads,
            play,
            egui,
            dock,
            panels,
            scene_target,
            game_target,
            history,
            stashed_history,
            dirty_at_play,
            prefabs,
            prefab_mode,
            ..
        } = self;
        let prefab_name = prefab_mode.as_ref().map(|m| m.name.clone());
        let panels_scope = reign_profile::scope("editor: panels");
        let output = egui.run_ui(input, |ui| {
            shortcuts(ui, app, panels, &mut requests);
            let fullscreen = panels.game_fullscreen;
            reign_profile::count("game fullscreen", f64::from(u8::from(fullscreen)));
            let panels_maximized = panels.maximized;
            if !fullscreen {
                let state = ToolbarState {
                    history,
                    stashed_history,
                    dirty,
                    dirty_at_play,
                    dock: &mut *dock,
                };
                let _t = reign_profile::scope("editor: toolbar");
                toolbar(ui, app, play, panels, state, &mut requests);
            }
            let style = crate::theme::dock_style(ui.style());
            let layer_names = app.layer_names();
            let tag_names = app.tag_names();
            let game_window = app.game_window_size();
            let mut viewer = Viewer {
                layer_names: &layer_names,
                tag_names: &tag_names,
                app: &mut *app,
                play: &*play,
                panels: &mut *panels,
                scene_texture: scene_target.as_ref().map(ViewTarget::texture),
                game_texture: game_target.as_ref().map(ViewTarget::texture),
                scene_smooth: scene_target.as_ref().is_some_and(|t| t.smooth),
                game_window,
                window,
                renderer: &mut *renderer,
                pads,
                event_loop,
                registry: registry.as_ref(),
                assets,
                prefabs: prefabs.as_ref(),
                prefab_mode: prefab_name.as_deref(),
                dirty,
            };
            if fullscreen {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                    viewer.ui(ui, &mut Tab::Game);
                    let hint_for =
                        viewer.panels.fullscreen_since.map(|t| t.elapsed().as_secs_f32());
                    if let Some(t) = hint_for.filter(|t| *t < 3.0) {
                        // On a dark plate, so it reads over the game's own
                        // text; fades out over its last second.
                        let fade = (3.0 - t).min(1.0);
                        let painter = ui.painter();
                        let galley = painter.layout_no_wrap(
                            "F11 to leave fullscreen".into(),
                            egui::FontId::proportional(16.0),
                            Color32::from_white_alpha((fade * 255.0) as u8),
                        );
                        let top = ui.max_rect().center_top() + Vec2::new(0.0, 16.0);
                        let text = Rect::from_min_size(
                            top - Vec2::new(galley.size().x / 2.0, 0.0),
                            galley.size(),
                        );
                        painter.rect_filled(
                            text.expand2(Vec2::new(14.0, 8.0)),
                            6.0,
                            Color32::from_rgba_unmultiplied(16, 16, 20, (fade * 245.0) as u8),
                        );
                        painter.galley(text.min, galley, Color32::WHITE);
                        ui.ctx().request_repaint();
                    }
                });
            } else if panels_maximized {
                // Maximize on Play: the Game tab alone under the toolbar.
                egui::CentralPanel::default().show(ui, |ui| viewer.ui(ui, &mut Tab::Game));
            } else {
                DockArea::new(dock)
                    .style(style)
                    .show_close_buttons(true)
                    .show_leaf_close_all_buttons(false)
                    .show_leaf_collapse_buttons(false)
                    .show_inside(ui, &mut viewer);
            }
            scene_dialogs(ui.ctx(), app, panels, &mut requests);
        });
        drop(panels_scope);
        self.app.set_play_mode(self.play.mode());
        self.panels.scene_shown = self.panels.scene_shown_now;
        self.panels.game_shown = self.panels.game_shown_now;
        // A hidden view keeps no focus: the game can't take keys from
        // behind another tab.
        self.panels.game_focused &= self.panels.game_shown;
        self.panels.scene_focused &= self.panels.scene_shown;
        self.follow_play_mode();
        if std::mem::take(&mut self.panels.open_canvas_tab) {
            layout::open_tab(&mut self.dock, Tab::Canvas);
        }
        // An icon the app just changed (a project setting): show it now.
        if let Some(icon) = self.app.take_window_icon() {
            match Icon::from_rgba(icon.rgba, icon.width, icon.height) {
                Ok(icon) => self.window.set_window_icon(Some(icon)),
                Err(e) => log::warn!("can't use that window icon: {e}"),
            }
        }
        // A new title (the project was renamed): shown with the next title
        // update, which compares the whole title.
        if let Some(title) = self.app.take_window_title() {
            self.base_title = title;
        }
        self.apply_create();
        self.save_layout(false);
        self.after_panels(selected_before);
        self.prefab_requests();
        self.draw_material_preview();
        self.draw_canvas_design();
        let quit = requests.quit;
        {
            let _t = reign_profile::scope("editor: notice edits");
            self.track_edits(base, requests);
        }
        self.auto_save_prefab();
        self.answer_switch();
        self.import_dropped(dropped);
        if quit {
            event_loop.exit();
        }
        self.egui_winit.handle_platform_output(&self.window, output.platform_output);
        let _present = reign_profile::scope("editor: draw UI");
        let ppp = output.pixels_per_point;
        let jobs = self.egui.tessellate(output.shapes, ppp);
        // Drained, not just read: egui checks every delta was applied.
        let mut textures = output.textures_delta;
        for (id, deltas) in textures.set.drain() {
            for delta in deltas {
                self.egui_wgpu.update_texture(
                    self.renderer.device(),
                    self.renderer.queue(),
                    id,
                    &delta,
                );
            }
        }
        let egui_wgpu = &mut self.egui_wgpu;
        self.renderer.present_with(|device, queue, encoder, view, size| {
            let screen = egui_wgpu::ScreenDescriptor {
                size_in_pixels: [size.0, size.1],
                pixels_per_point: ppp,
            };
            let buffers = egui_wgpu.update_buffers(device, queue, encoder, &jobs, &screen);
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("editor ui"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            egui_wgpu.render(&mut pass, &jobs, &screen);
            buffers
        });
        for id in textures.free.drain() {
            self.egui_wgpu.free_texture(&id);
        }
    }

    /// Draws the Material tab's preview with the game's renderer when the
    /// tab asks (it was shown and something changed), into a frame of its
    /// own that the tab shows next frame.
    fn draw_material_preview(&mut self) {
        if self.material_preview_unsupported {
            return;
        }
        let Some(db) = self.app.assets() else { return };
        let Some((material, setup)) = self.panels.material.gpu_request(db) else { return };
        if self.material_preview.is_none() {
            // 16:9 like every frame the renderer draws, at twice the view.
            let renderer = self.renderer.sibling((VIEW_WIDTH * 2, VIEW_HEIGHT * 2));
            let Some(offscreen) = renderer.offscreen() else { return };
            let id = self.egui_wgpu.register_native_texture(
                self.renderer.device(),
                &offscreen.raw_view,
                wgpu::FilterMode::Linear,
            );
            self.material_preview = Some((renderer, id));
        }
        let Some((renderer, id)) = &mut self.material_preview else { return };
        if self.app.draw_material_preview(renderer, &material, &setup) {
            self.panels.material.gpu_preview = Some(*id);
        } else {
            self.material_preview_unsupported = true;
            self.panels.material.gpu_preview = None;
        }
    }

    /// Draws the Canvas tab's design view when the tab showed it last
    /// frame: the chosen canvas laid out on a frame the chosen resolution
    /// big, by a renderer of its own, for the tab to show next frame.
    fn draw_canvas_design(&mut self) {
        let Some(wanted) = self.panels.canvas.wanted.take() else { return };
        if self.panels.canvas.unsupported {
            return;
        }
        let (canvas, showing, size) = wanted;
        if self.canvas_design.as_ref().is_some_and(|(_, _, s)| *s != size)
            && let Some((_, id, _)) = self.canvas_design.take()
        {
            self.egui_wgpu.free_texture(&id);
        }
        if self.canvas_design.is_none() {
            let renderer = self.renderer.sibling(size);
            let Some(offscreen) = renderer.offscreen() else { return };
            let id = self.egui_wgpu.register_native_texture(
                self.renderer.device(),
                &offscreen.raw_view,
                wgpu::FilterMode::Linear,
            );
            self.canvas_design = Some((renderer, id, size));
        }
        let Some((renderer, id, _)) = &mut self.canvas_design else { return };
        if self.app.draw_ui_design(renderer, canvas, showing) {
            self.panels.canvas.drawn = Some((wanted, *id));
        } else {
            self.panels.canvas.unsupported = true;
            self.panels.canvas.drawn = None;
        }
    }

    /// Draws the Scene and Game tabs' frames, each only while its tab is
    /// shown: Scene through the editor camera ([`EditorApp::draw_scene`]),
    /// Game through the game's camera ([`App::draw`]). The game ticked
    /// once already; drawing twice doesn't run it again.
    ///
    /// Both are drawn by the one renderer, which keeps its GPU resources
    /// (textures, meshes, materials) for both, by pointing its offscreen
    /// frame at each tab's target in turn. Its internal frame is sized by
    /// the offscreen's whole-number scale, so while both show, Scene is
    /// drawn at Game's scale and shown resized, rather than the renderer
    /// remaking its targets twice a frame.
    ///
    /// In Prefab Mode only the Scene tab draws, always through the editor
    /// camera (framed on the prefab if there's none): the game's own frame
    /// would show a prefab as if it were the game.
    fn draw_views(&mut self) {
        let prefab = self.prefab_mode.is_some();
        let fullscreen = self.panels.game_fullscreen;
        let solo_game = fullscreen || self.panels.maximized;
        let show_game = !prefab && (solo_game || self.panels.game_shown);
        let show_scene = !solo_game && self.panels.scene_shown;
        // Until there's an editor camera, it starts where the game's is.
        let need_camera = self.panels.scene_camera.is_none();
        self.fit_view_targets(show_scene, show_game);
        self.panels.drawn_scene = None;
        if prefab {
            if self.panels.scene_camera.is_none() {
                // Entering, or Reset view: framed on the prefab.
                self.panels.scene_camera = Some(self.frame_prefab().0);
            }
            if show_scene {
                if let Some(target) = &self.scene_target {
                    self.renderer.set_offscreen(Some(target.offscreen.clone()));
                }
                let camera = self.panels.scene_camera.expect("framed above");
                let view = SceneView {
                    selected: self.panels.selected,
                    three_d: self.panels.scene_3d,
                    ..camera
                };
                let drawn = self.app.draw_scene(&mut self.renderer, view);
                self.panels.prefab_undrawn = !drawn;
                if drawn {
                    self.panels.drawn_scene = Some(camera);
                }
            }
            return;
        }
        if show_scene || need_camera {
            if let Some(target) = &self.scene_target {
                self.renderer.set_offscreen(Some(target.offscreen.clone()));
            }
            if let Some(camera) = self.panels.scene_camera
                && self.app.draw_scene(
                    &mut self.renderer,
                    SceneView {
                        selected: self.panels.selected,
                        three_d: self.panels.scene_3d,
                        ..camera
                    },
                )
            {
                self.panels.drawn_scene = Some(camera);
            } else {
                // No editor camera yet, or an app without one: the Scene
                // tab shows the game's frame.
                self.app.draw(&mut self.renderer, self.play.alpha());
                if self.panels.scene_camera.is_none() {
                    self.panels.scene_camera = self.app.view_origin().map(SceneView::new);
                }
            }
        }
        if show_game {
            if let Some(target) = &self.game_target {
                self.renderer.set_offscreen(Some(target.offscreen.clone()));
            }
            self.app.draw(&mut self.renderer, self.play.alpha());
        }
    }

    /// Sizes the Scene and Game tabs' frames for the space they had last
    /// frame and keeps egui's textures pointing at them.
    fn fit_view_targets(&mut self, show_scene: bool, show_game: bool) {
        let ppp = self.egui.pixels_per_point();
        let px = |r: Rect| ((r.width() * ppp) as u32, (r.height() * ppp) as u32);
        let fill = self.panels.fill_view;
        let whole = |space| game_view_scale(space, fill);
        // F11 shows the game as a fullscreen window would.
        let aspect = if self.panels.game_fullscreen {
            game_view::Aspect::Free
        } else {
            self.panels.game_options.aspect
        };
        let window = self.app.game_window_size();
        let (game_size, game_smooth) = match self.panels.game_space {
            Some(space) => game_view::frame_size(aspect, px(space), window, whole),
            None => ((VIEW_WIDTH, VIEW_HEIGHT), false),
        };
        let (own_scale, scene_smooth) =
            self.panels.scene_space.map_or((1, false), |s| whole(px(s)));
        let scene_scale =
            if show_scene && show_game { view_scale(game_size.0, game_size.1) } else { own_scale };
        let scene_size = (VIEW_WIDTH * scene_scale, VIEW_HEIGHT * scene_scale);
        let scene_smooth = scene_smooth || scene_scale != own_scale;
        let mut fit = |target: &mut Option<ViewTarget>, size: (u32, u32), smooth: bool| {
            if target.as_ref().is_some_and(|t| t.offscreen.size == size && t.smooth == smooth) {
                return;
            }
            let offscreen = self.renderer.create_offscreen(size.0, size.1);
            let device = self.renderer.device();
            let filter = if smooth { wgpu::FilterMode::Linear } else { wgpu::FilterMode::Nearest };
            let id = match target {
                Some(t) => {
                    self.egui_wgpu.update_egui_texture_from_wgpu_texture(
                        device,
                        &offscreen.raw_view,
                        filter,
                        t.id,
                    );
                    t.id
                }
                None => self.egui_wgpu.register_native_texture(device, &offscreen.raw_view, filter),
            };
            *target = Some(ViewTarget { id, offscreen, smooth });
        };
        fit(&mut self.scene_target, scene_size, scene_smooth);
        fit(&mut self.game_target, game_size, game_smooth);
    }

    /// Play brings the Game tab to the front (and maximizes it, if asked);
    /// Stop puts back the tabs that were in front before.
    fn follow_play_mode(&mut self) {
        let mode = self.play.mode();
        let was = std::mem::replace(&mut self.last_mode, mode);
        match (was == PlayMode::Edit, mode == PlayMode::Edit) {
            (true, false) => {
                self.front = Some(layout::show_game(&mut self.dock));
                self.panels.maximized = self.panels.game_options.maximize_on_play;
                self.panels.game_focused = true;
            }
            (false, true) => {
                if let Some(front) = self.front.take() {
                    layout::restore_front(&mut self.dock, front);
                }
                self.panels.maximized = false;
                self.panels.game_focused = false;
            }
            _ => {}
        }
    }
}

/// What to do about the window's fullscreen state this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FullscreenSync {
    /// The Game view's fullscreen state changed: give it to the window.
    Apply(bool),
    /// The window left fullscreen by other means: the Game view follows.
    UserLeft,
    Nothing,
}

/// Compares the fullscreen state the Game view `wanted`, the one last
/// `applied` to the window `since` ago, and whether the window `is`
/// fullscreen now. The window is only told when the wanted state changes,
/// so a window the user made fullscreen themselves (macOS) is left alone,
/// and leaving fullscreen by other means is noticed rather than undone.
/// A second's grace covers platforms that switch fullscreen asynchronously.
fn fullscreen_sync(wanted: bool, applied: bool, is: bool, since: Duration) -> FullscreenSync {
    if wanted != applied {
        FullscreenSync::Apply(wanted)
    } else if applied && !is && since > Duration::from_secs(1) {
        FullscreenSync::UserLeft
    } else {
        FullscreenSync::Nothing
    }
}

/// What the editor knows about a key event besides the key.
#[derive(Clone, Copy, Debug)]
struct KeyState {
    pressed: bool,
    repeat: bool,
    /// Ctrl (Cmd on macOS) is held.
    command: bool,
    /// Playing, with the Game view focused or hovered and no text field
    /// taking keys.
    game_has_keyboard: bool,
}

/// Where a key event goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyRoute {
    /// F11 pressed: the editor switches fullscreen; nobody else sees it.
    ToggleFullscreen,
    /// To egui (the editor's panels), the game, or both.
    To { egui: bool, game: bool },
}

/// Routes a key: releases reach both (so nothing stays held), F11 is the
/// editor's even while the game has the keyboard (a hosted game can't change
/// the window), the editor's Ctrl shortcuts never reach the game, and the
/// rest goes to the game when it has the keyboard, else to the editor.
fn route_key(key: PhysicalKey, state: KeyState) -> KeyRoute {
    if !state.pressed {
        return KeyRoute::To { egui: true, game: true };
    }
    if key == PhysicalKey::Code(KeyCode::F11) {
        if state.repeat {
            // Held down: swallowed, so it doesn't flicker in and out.
            return KeyRoute::To { egui: false, game: false };
        }
        return KeyRoute::ToggleFullscreen;
    }
    let shortcut = matches!(
        key,
        PhysicalKey::Code(KeyCode::KeyZ | KeyCode::KeyY | KeyCode::KeyS | KeyCode::KeyD)
    );
    if state.command && shortcut {
        return KeyRoute::To { egui: true, game: false };
    }
    let game = state.game_has_keyboard;
    KeyRoute::To { egui: !game, game }
}

/// The scale to render the frame at for a Game view of `space` physical
/// pixels, and whether to sample it smoothly. Normally the largest whole
/// number that fits, drawn with crisp pixels. With `fill`, where no whole
/// number fits exactly, the next scale up, shrunk smoothly onto the view so
/// it fills it (the view keeps 16:9; only a different aspect leaves bars).
pub(crate) fn game_view_scale(space: (u32, u32), fill: bool) -> (u32, bool) {
    let whole = view_scale(space.0, space.1);
    let fits_exactly = (VIEW_WIDTH * whole == space.0 && VIEW_HEIGHT * whole <= space.1)
        || (VIEW_HEIGHT * whole == space.1 && VIEW_WIDTH * whole <= space.0);
    // Smaller than the view at 1x: it's shrunk either way.
    let bigger_than_view = space.0 > VIEW_WIDTH && space.1 > VIEW_HEIGHT;
    if fill && !fits_exactly && bigger_than_view { (whole + 1, true) } else { (whole, false) }
}

impl<A: EditorApp> Session<A> {
    /// Applies queued asset changes at the frame boundary, logs them, and
    /// lets the app refresh.
    fn reload_assets(&mut self, event_loop: &ActiveEventLoop) {
        let Some(db) = self.app.assets() else { return };
        let changes = db.apply_changes();
        if changes.is_empty() {
            return;
        }
        for change in &changes {
            let what = change.kind.name();
            match (change.removed, change.sim_affecting()) {
                (true, _) => log::warn!("{what} removed: {}", change.path),
                (false, true) => {
                    log::warn!("simulation data changed: reloaded {what} {}", change.path)
                }
                (false, false) => log::info!("reloaded {what} {}", change.path),
            }
        }
        let view = self.panels.game_rect_px(self.egui.pixels_per_point());
        let mut ctx = Ctx::hosted(&self.window, &mut self.renderer, &self.pads, event_loop, view);
        self.app.assets_changed(&mut ctx, &changes);
        let prefab_changes: Vec<reign_assets::Guid> = changes
            .iter()
            .filter(|c| c.kind == reign_assets::AssetKind::Prefab && !c.removed)
            .map(|c| c.guid)
            .collect();
        for guid in prefab_changes {
            self.refresh_instances(Some(guid));
        }
        self.panels.project.changed(&changes);
        for change in changes.iter().filter(|c| !c.removed) {
            self.panels.painter.reloaded(db, change.guid);
            self.panels.anim.reloaded(db, change.guid);
            self.panels.particles.reloaded(db, change.guid);
            self.panels.lighting.reloaded(db, change.guid);
            self.panels.material.reloaded(db, change.guid);
        }
    }

    /// Follows what the panels did this frame: which selection the
    /// Inspector shows, and assets the Project panel asked to open.
    /// Makes the object a Create menu or shortcut asked for, in the middle
    /// of the view, and selects it.
    fn apply_create(&mut self) {
        let Some(request) = self.panels.create.take() else { return };
        let at = match self.panels.drawn_scene.or(self.panels.scene_camera) {
            Some(view) => {
                let (w, h) = view.size();
                (view.origin.0 + w / 2.0, view.origin.1 + h / 2.0)
            }
            None => {
                let (x, y) = self.app.view_origin().unwrap_or((0.0, 0.0));
                let zoom = self.app.view_zoom();
                (x + VIEW_WIDTH as f32 / 2.0 / zoom, y + VIEW_HEIGHT as f32 / 2.0 / zoom)
            }
        };
        let at = (at.0.round() as i32, at.1.round() as i32);
        let parent = request.parent.filter(|p| self.app.scene().is_some_and(|s| s.contains(*p)));
        let (id, label) = match &request.item {
            Some(item) => {
                let name = item.rsplit('/').next().unwrap_or(item);
                (self.app.create(item, parent, at), format!("Create {name}"))
            }
            None => {
                let Some(scene) = self.app.scene_mut() else { return };
                let id = match parent {
                    Some(p) => scene.spawn_child(p, "GameObject"),
                    None => scene.spawn("GameObject"),
                };
                scene.set_world_position(id, reign_core::FxVec2::from_px(at.0, at.1));
                let label = if parent.is_some() { "Create empty child" } else { "Create empty" };
                (Some(id), label.to_owned())
            }
        };
        match id {
            Some(id) => {
                // A prefab saves one root: new objects go under it.
                if self.prefab_mode.is_some()
                    && let Some(scene) = self.app.scene_mut()
                {
                    prefab_ui::adopt(scene, id);
                }
                self.panels.selected = Some(id);
                self.panels.status = Some(label.clone());
                self.panels.edit_label = Some(label);
            }
            None => self.panels.status = Some(format!("{label}: the app couldn't make it")),
        }
    }

    fn after_panels(&mut self, (object, asset): (Option<ObjectId>, Option<reign_assets::Guid>)) {
        let panels = &mut self.panels;
        if panels.project.selected != asset && panels.project.selected.is_some() {
            panels.inspect_asset = true;
        }
        if panels.selected != object && panels.selected.is_some() {
            panels.inspect_asset = false;
        }
        if let Some(status) = panels.project.status.take() {
            log::info!("{status}");
            panels.status = Some(status);
        }
        let (Some(open), Some(db)) = (panels.project.open.take(), self.app.assets()) else {
            return;
        };
        let tab = match open {
            Open::Tilemap(guid) => {
                panels.painter.open(db, guid);
                // Picked by hand: showing the tab mustn't swap in the
                // scene's tilemap.
                panels.tilemap_visible = true;
                Tab::Tilemap
            }
            Open::Slicer(guid) => {
                panels.slicer.open(db, guid);
                Tab::Sprites
            }
            Open::Animation(guid) => {
                panels.anim.open(db, guid);
                Tab::Animation
            }
            Open::Particles(guid) => {
                panels.particles.open(db, guid);
                Tab::Particles
            }
            Open::Lighting(guid) => {
                panels.lighting.open(db, guid);
                Tab::Lighting
            }
            Open::Material(guid) => {
                panels.material.open(db, guid);
                Tab::Material
            }
            Open::Prefab(guid) => {
                self.enter_prefab_mode(guid);
                Tab::Hierarchy
            }
            Open::Scene(guid) => {
                if let (Some(root), Some(path)) = (db.root(), db.path(guid)) {
                    self.request_switch(Switch::Open(root.join(path)));
                }
                return;
            }
            Open::NewScene { folder } => {
                if let Some(root) = db.root() {
                    let dir = root.join(&folder);
                    let label = scenes::folder_label(&dir, Some(root));
                    panels.new_scene = Some(NewScene::new(dir, label));
                }
                return;
            }
        };
        layout::open_tab(&mut self.dock, tab);
    }

    /// Notices scene edits made through the UI and records them for undo,
    /// then carries out undo, redo, save and open.
    fn track_edits(&mut self, base: Option<Scene>, requests: Requests) {
        if requests.run_changed || std::mem::take(&mut self.swapped) {
            // Play, Stop or Prefab Mode swapped the scene; that isn't an
            // edit.
            self.edit_base = None;
        } else if self.app.scene() != base.as_ref() {
            if self.edit_base.is_none() {
                self.edit_base = base;
            }
            if self.prefab_mode.is_none() {
                self.app.scene_edited();
                // Instances keep their overrides up to date, so a change
                // to their prefab keeps them.
                if let (Some(p), Some(db), Some(scene)) =
                    (&self.prefabs, self.app.assets(), self.app.scene_mut())
                {
                    prefab_ui::sync_all(scene, &p.with(db));
                }
            }
        }
        // A drag is one edit: record it when the pointer lets go.
        let dragging = self.egui.input(|i| i.pointer.any_down());
        if !dragging || requests.undo || requests.redo {
            self.commit_edit();
        }
        let history = &mut self.history;
        let done = match (requests.undo, requests.redo, self.app.scene_mut()) {
            (true, _, Some(scene)) => history.undo(scene).map(|l| format!("Undid {l}")),
            (_, true, Some(scene)) => history.redo(scene).map(|l| format!("Redid {l}")),
            _ => None,
        };
        if let Some(done) = done {
            if self.prefab_mode.is_none() {
                self.app.scene_edited();
            }
            self.panels.status = Some(done);
        }
        if requests.save {
            self.save();
        }
        if let Some(path) = requests.open {
            self.request_switch(Switch::Open(path));
        }
        if let Some(path) = requests.new_scene {
            self.request_switch(Switch::Create(path));
        }
    }

    /// Opens or makes a scene, asking first if unsaved changes would be lost.
    fn request_switch(&mut self, to: Switch) {
        if self.unsaved_scene_changes() {
            self.panels.pending_switch = Some(to);
        } else {
            self.switch_scene(to);
        }
    }

    fn unsaved_scene_changes(&mut self) -> bool {
        if self.prefab_mode.is_some() {
            return false;
        }
        if self.play.in_run() {
            return self.dirty_at_play;
        }
        let scene = self.app.scene().cloned();
        self.dirty(&scene)
    }

    /// Carries out the "Save changes?" answer, once given.
    fn answer_switch(&mut self) {
        let Some(answer) = self.panels.switch_answer.take() else { return };
        let Some(to) = self.panels.pending_switch.take() else { return };
        match answer {
            Answer::Done(SaveChoice::Save) => {
                self.stop_run();
                // A failed save says why in the status bar; stay put.
                if self.save() {
                    self.switch_scene(to);
                }
            }
            Answer::Done(SaveChoice::DontSave) => self.switch_scene(to),
            Answer::Cancelled | Answer::Waiting => {}
        }
    }

    fn switch_scene(&mut self, to: Switch) {
        match to {
            Switch::Open(path) => self.open(&path),
            Switch::Create(path) => self.create_scene(&path),
        }
    }

    /// Writes a new scene file at `path` and opens it.
    fn create_scene(&mut self, path: &std::path::Path) {
        let name = file_name(path);
        let Some(text) = self.app.new_scene_text() else {
            self.panels.status = Some("This app can't make scenes".into());
            return;
        };
        // Inside the asset folder, through the asset database, so the scene
        // gets its .meta (GUID) at once.
        let asset = self.app.assets().and_then(|db| {
            let relative = path.strip_prefix(db.root()?).ok()?;
            Some((db, relative.to_string_lossy().replace('\\', "/")))
        });
        let written = match asset {
            Some((db, asset)) => {
                db.create(&asset, text.as_bytes()).map(drop).map_err(|e| e.to_string())
            }
            None if path.exists() => Err("it already exists".into()),
            None => path
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(path, text))
                .map_err(|e| e.to_string()),
        };
        match written {
            Ok(()) => {
                log::info!("created the scene {}", path.display());
                self.open(path);
            }
            Err(e) => self.panels.status = Some(format!("Couldn't create {name}: {e}")),
        }
    }

    /// Copies files dropped from the system's file manager into the folder
    /// the Project panel shows, and brings the panel up.
    fn import_dropped(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let Some(db) = self.app.assets() else { return };
        if db.root().is_none() {
            self.panels.status =
                Some("Packed assets are read-only: run the editor on the asset folder".into());
            return;
        }
        let folder = self.panels.project.folder.clone();
        let mut imported = assets_ui::import(db, &folder, &paths);
        // A model's textures come along when they sit where it says (as
        // Unity users drop a model from its export folder): an FBX file's
        // `<name>.fbm` folder, and the image files it names by a path
        // relative to it (into the same place under the panel's folder) or
        // by an absolute path (next to it, where the importer looks too).
        // Ones already in the project are left alone.
        let root = db.root().map(std::path::Path::to_path_buf).unwrap_or_default();
        let at = |relative: &str| match (folder.as_str(), relative) {
            ("", r) | (r, "") => r.to_owned(),
            (f, r) => format!("{f}/{r}"),
        };
        let mut extra: Vec<(String, PathBuf)> = Vec::new();
        for model in &paths {
            let fbx = model.extension().is_some_and(|e| e.eq_ignore_ascii_case("fbx"));
            let (true, Some(beside), Some(stem)) = (fbx, model.parent(), model.file_stem()) else {
                continue;
            };
            let fbm = format!("{}.fbm", stem.to_string_lossy());
            extra.push((String::new(), beside.join(&fbm)));
            let bytes = std::fs::read(model).unwrap_or_default();
            for written in reign_assets::fbx_texture_files(&bytes) {
                let absolute = written.starts_with('/') || written.as_bytes().get(1) == Some(&b':');
                let parts: Vec<&str> =
                    written.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
                let Some((name, dirs)) = parts.split_last() else { continue };
                if absolute {
                    extra.push((String::new(), PathBuf::from(&written)));
                } else if !dirs.contains(&"..") {
                    extra.push((dirs.join("/"), beside.join(parts.join("/"))));
                }
                // A texture moved next to the model, whatever the path says.
                extra.push((String::new(), beside.join(name)));
            }
        }
        for (sub, source) in extra {
            let Some(name) = source.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            let into = at(&sub);
            let target = root.join(at(format!("{sub}/{name}").trim_start_matches('/')));
            if !source.exists() || target.exists() || paths.iter().any(|p| source.starts_with(p)) {
                continue;
            }
            let more = assets_ui::import(db, &into, std::slice::from_ref(&source));
            imported.files += more.files;
            imported.errors.extend(more.errors);
        }
        for error in &imported.errors {
            log::warn!("import: {error}");
        }
        let into = if folder.is_empty() { "assets".to_owned() } else { format!("assets/{folder}") };
        let mut status = format!("Imported {} file(s) into {into}", imported.files);
        if let Some(first) = imported.errors.first() {
            status += &format!("; {} failed ({first})", imported.errors.len());
        }
        log::info!("{status}");
        self.panels.status = Some(status);
        layout::open_tab(&mut self.dock, Tab::Project);
    }

    /// Writes the dock's layout to the project when it changed: checked
    /// once a second, or now when `now`.
    fn save_layout(&mut self, now: bool) {
        let Some(file) = &self.layout_file else { return };
        if !now && self.layout_checked.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.layout_checked = Instant::now();
        let text = layout::to_text(&self.dock);
        if text == self.layout_text {
            return;
        }
        if let Err(e) = layout::save(file, &text) {
            log::warn!("can't save the editor layout to {}: {e}", file.display());
        }
        // Not retried every second when the folder can't be written.
        self.layout_text = text;
    }

    /// Sets the scene aside and edits the prefab `guid` on its own.
    fn enter_prefab_mode(&mut self, guid: reign_assets::Guid) {
        let (Some(_), Some(db)) = (&self.prefabs, self.app.assets()) else { return };
        if self.play.in_run() {
            self.panels.status = Some("Stop first: Prefab Mode edits the prefab on its own".into());
            return;
        }
        if self.prefab_mode.is_some() {
            self.exit_prefab_mode();
        }
        let prefabs = self.prefabs.as_ref().expect("checked");
        let opened = prefab_ui::open(guid, &prefabs.with(db));
        let scene = match opened {
            Ok(scene) => scene,
            Err(e) => {
                self.panels.status = Some(format!("Couldn't open the prefab: {e}"));
                return;
            }
        };
        self.commit_edit();
        let Some(current) = self.app.scene_mut() else { return };
        let stashed = std::mem::replace(current, scene);
        let name = db.path(guid).map_or_else(|| "prefab".into(), |p| assets_ui_file_label(&p));
        self.prefab_mode = Some(prefab_ui::PrefabMode {
            guid,
            name: name.clone(),
            scene: stashed,
            history: std::mem::take(&mut self.history),
            saved: self.saved.take(),
            selected: self.panels.selected.take(),
            view: prefab_ui::SavedView { camera: None, three_d: false },
        });
        // Its own camera, framed on the prefab, in 3D if it has 3D objects;
        // the scene's is kept for Back.
        let (camera, three_d) = self.frame_prefab();
        let kept = self.swap_scene_view(prefab_ui::SavedView { camera: Some(camera), three_d });
        if let Some(mode) = &mut self.prefab_mode {
            mode.view = kept;
        }
        // Shown where the prefab is drawn.
        layout::open_tab(&mut self.dock, Tab::Scene);
        self.panels.selected = self.app.scene().and_then(|s| s.roots().first().copied());
        // A UI prefab opens in the Canvas tab too.
        if let Some(canvas) = self.panels.selected.and_then(|r| self.app.ui_canvas_of(r)) {
            self.panels.canvas.show(canvas, None);
            layout::open_tab(&mut self.dock, Tab::Canvas);
        }
        self.dirty_cache = None;
        self.swapped = true;
        self.panels.status = Some(format!("Prefab Mode: {name}"));
        log::info!("prefab mode: {name}");
    }

    /// A Scene-view camera framed on the open scene's objects (the prefab,
    /// in Prefab Mode), and whether it has 3D objects to look at in 3D.
    fn frame_prefab(&self) -> (SceneView, bool) {
        let Some(scene) = self.app.scene() else { return prefab_ui::framed(&[], &[]) };
        let ids = scene.walk();
        let boxes: Vec<_> = ids.iter().map(|id| gizmo::world_box(scene, *id)).collect();
        let spheres: Vec<_> = ids.iter().filter_map(|id| self.app.object_3d(*id)).collect();
        prefab_ui::framed(&boxes, &spheres)
    }

    /// Puts the Scene view's camera back to what [`prefab_ui::SavedView`]
    /// kept, and forgets any move or glide in progress on the other one.
    fn swap_scene_view(&mut self, to: prefab_ui::SavedView) -> prefab_ui::SavedView {
        let was = to.swap_into(&mut self.panels.scene_camera, &mut self.panels.scene_3d);
        self.panels.view_anim = None;
        self.panels.drag = None;
        self.panels.handle_drag = None;
        self.panels.flying = false;
        was
    }

    /// In Prefab Mode with Auto Save on: saves the prefab once an edit is
    /// done (see [`prefab_ui::auto_save_due`]).
    fn auto_save_prefab(&mut self) {
        if self.prefab_mode.is_none() || !self.panels.prefab_auto_save {
            return;
        }
        let pointer_down = self.egui.input(|i| i.pointer.any_down());
        let typing = self.egui.egui_wants_keyboard_input();
        let scene = self.app.scene().cloned();
        let dirty = self.dirty(&scene);
        if prefab_ui::auto_save_due(true, dirty, pointer_down, typing) {
            self.save_prefab();
        }
    }

    /// Brings the scene back, with its instances updated from the prefab.
    fn exit_prefab_mode(&mut self) {
        let Some(mode) = self.prefab_mode.take() else { return };
        self.swap_scene_view(mode.view);
        self.commit_edit();
        if let Some(scene) = self.app.scene_mut() {
            *scene = mode.scene;
        }
        self.history = mode.history;
        self.saved = mode.saved;
        self.dirty_cache = None;
        self.swapped = true;
        self.panels.selected = mode.selected;
        self.refresh_instances(Some(mode.guid));
        self.app.scene_edited();
        self.panels.status = Some("Back to the scene".into());
    }

    /// Writes the prefab being edited in Prefab Mode.
    fn save_prefab(&mut self) {
        let (Some(mode), Some(prefabs), Some(db), Some(scene)) =
            (&self.prefab_mode, &self.prefabs, self.app.assets(), self.app.scene())
        else {
            return;
        };
        let status = match prefab_ui::save_text(scene, &prefabs.with(db)) {
            Ok(text) => match db.write(mode.guid, text.as_bytes()) {
                Ok(()) => {
                    self.saved = Some(saved_text_hash(scene));
                    self.dirty_cache = None;
                    prefabs.clear();
                    format!("Saved {}", mode.name)
                }
                Err(e) => format!("Couldn't write {}: {e}", mode.name),
            },
            Err(e) => format!("Couldn't save the prefab: {e}"),
        };
        log::info!("{status}");
        self.panels.status = Some(status);
    }

    /// Re-stamps the saved instances of a prefab (every prefab, for
    /// `None`) in the open scene, or the scene set aside in Prefab Mode.
    fn refresh_instances(&mut self, guid: Option<reign_assets::Guid>) {
        let (Some(prefabs), Some(db)) = (&self.prefabs, self.app.assets()) else { return };
        prefabs.clear();
        let lookup = prefabs.with(db);
        let scene = match &mut self.prefab_mode {
            Some(mode) => Some(&mut mode.scene),
            None => self.app.scene_mut(),
        };
        if let Some(scene) = scene {
            let n = prefab_ui::refresh_instances(scene, guid, &lookup);
            if n > 0 {
                log::info!("updated {n} prefab instance(s)");
            }
        }
    }

    /// Carries out the prefab buttons, the breadcrumb and objects dropped
    /// on the Project panel.
    fn prefab_requests(&mut self) {
        if std::mem::take(&mut self.panels.prefab_save) {
            self.save_prefab();
        }
        if std::mem::take(&mut self.panels.prefab_back) {
            self.exit_prefab_mode();
        }
        let (Some(prefabs), Some(db)) = (&self.prefabs, self.app.assets()) else { return };
        let lookup = prefabs.with(db);
        if let Some((object, folder)) = self.panels.project.make_prefab.take()
            && let Some(scene) = self.app.scene_mut()
        {
            let status = match prefab_ui::create(scene, object, &folder, db, &lookup) {
                Ok(path) => {
                    self.panels.edit_label = Some("Make prefab".into());
                    format!("Made prefab {path}")
                }
                Err(e) => format!("Couldn't make a prefab: {e}"),
            };
            self.panels.status = Some(status);
        }
        let Some(action) = self.panels.prefab_action.take() else { return };
        use inspector::PrefabAction as P;
        let Some(scene) = self.app.scene_mut() else { return };
        let (label, result): (&str, Result<(), String>) = match action {
            P::SelectAsset(guid) => {
                self.panels.project.selected = Some(guid);
                if let Some(path) = db.path(guid) {
                    self.panels.project.folder =
                        path.rsplit_once('/').map_or(String::new(), |(d, _)| d.to_owned());
                }
                ("", Ok(()))
            }
            P::Open(guid) => {
                drop(lookup);
                self.enter_prefab_mode(guid);
                return;
            }
            P::ApplyAll(root) => {
                let guid = scene.get::<reign_assets::PrefabInstance>(root).map(|i| i.prefab.guid);
                let applied =
                    reign_assets::prefab::apply_all(scene, root, &lookup).and_then(|text| {
                        let guid = guid.ok_or("not an instance")?;
                        db.write(guid, text.as_bytes()).map_err(|e| e.to_string())?;
                        Ok(guid)
                    });
                match applied {
                    Ok(guid) => {
                        drop(lookup);
                        self.refresh_instances(Some(guid));
                        self.panels.edit_label = Some("Apply prefab".into());
                        self.panels.status = Some("Applied the overrides to the prefab".into());
                        return;
                    }
                    Err(e) => ("Apply prefab", Err(e)),
                }
            }
            P::RevertAll(root) => {
                ("Revert prefab", reign_assets::prefab::revert_all(scene, root, &lookup))
            }
            P::Unpack(root) => {
                reign_assets::prefab::unpack(scene, root);
                ("Unpack prefab", Ok(()))
            }
            P::Revert(root, object, path) => (
                "Revert override",
                reign_assets::prefab::revert_property(scene, root, object, &path, &lookup),
            ),
        };
        match result {
            Ok(()) if !label.is_empty() => self.panels.edit_label = Some(label.into()),
            Ok(()) => {}
            Err(e) => self.panels.status = Some(format!("{label}: {e}")),
        }
    }

    fn commit_edit(&mut self) {
        if let Some(before) = self.edit_base.take() {
            let label = self.panels.edit_label.take().unwrap_or_else(|| "Edit".into());
            self.history.record(label, before);
        }
    }

    /// Saves the scene (or the prefab in Prefab Mode). Returns whether the
    /// scene file was written.
    fn save(&mut self) -> bool {
        if self.prefab_mode.is_some() {
            self.save_prefab();
            return false;
        }
        let mut wrote = false;
        let status = if self.play.in_run() {
            "Stop first: changes made while playing are discarded".to_owned()
        } else {
            // Prefab instances are saved as their prefab and overrides.
            let saved_form = match (self.app.scene(), &self.prefabs, self.app.assets()) {
                (Some(scene), Some(p), Some(db)) => {
                    reign_assets::prefab::saved_form(scene, &p.with(db)).ok()
                }
                _ => None,
            };
            match (saved_form.as_ref().or(self.app.scene()), self.app.scene_path()) {
                (Some(scene), Some(path)) => match scene.to_ron() {
                    Ok(text) => match std::fs::write(&path, text) {
                        Ok(()) => {
                            wrote = true;
                            self.dirty_cache = None;
                            log::info!("saved the scene to {}", path.display());
                            format!("Saved {}", file_name(&path))
                        }
                        Err(e) => format!("Couldn't write {}: {e}", path.display()),
                    },
                    Err(e) => format!("Couldn't save: {e}"),
                },
                (Some(_), None) => "This scene has no file to save to".to_owned(),
                (None, _) => "No scene".to_owned(),
            }
        };
        if wrote {
            self.saved = self.app.scene().map(saved_text_hash);
        }
        self.panels.status = Some(status);
        wrote
    }

    /// Ends a run, putting back the scene and history from before Play.
    fn stop_run(&mut self) {
        if let Some(snapshot) = self.play.stop() {
            self.app.restore(snapshot);
        }
        if let Some(stashed) = self.stashed_history.take() {
            self.history = stashed;
        }
    }

    fn open(&mut self, path: &std::path::Path) {
        self.exit_prefab_mode();
        self.stop_run();
        self.panels.status = Some(match self.app.open_scene(path) {
            Ok(()) => {
                self.history.clear();
                self.edit_base = None;
                self.saved = None;
                self.panels.selected = None;
                self.panels.scene_camera = None;
                log::info!("opened {}", path.display());
                format!("Opened {}", file_name(path))
            }
            Err(e) => {
                log::warn!("couldn't open {}: {e}", path.display());
                format!("Couldn't open {}: {e}", file_name(path))
            }
        });
    }

    /// The window title: the scene's file, with `*` when it has unsaved
    /// changes.
    fn update_title(&mut self, dirty: bool) {
        let file = self.app.scene_path().map(|p| format!(" - {}", file_name(&p)));
        let title = format!(
            "{}{}{}",
            self.base_title,
            file.unwrap_or_default(),
            if dirty { "*" } else { "" }
        );
        if title != self.title {
            self.window.set_title(&title);
            self.title = title;
        }
    }
}

impl<A: EditorApp> Session<A> {
    /// Whether saving would change the file. Worked out from the text that
    /// would be written, so runtime-only objects and fields don't count, and
    /// only again when the scene changed.
    fn dirty(&mut self, scene: &Option<Scene>) -> bool {
        let Some(scene) = scene else { return false };
        match &self.dirty_cache {
            Some((seen, dirty)) if seen == scene => *dirty,
            _ => {
                let dirty = Some(saved_text_hash(scene)) != self.saved;
                self.dirty_cache = Some((scene.clone(), dirty));
                dirty
            }
        }
    }
}

/// A hash of what saving `scene` would write.
fn saved_text_hash(scene: &Scene) -> u64 {
    scene.to_ron().map_or(0, |text| checksum(&text))
}

fn assets_ui_file_label(path: &str) -> String {
    crate::inspector::file_label(path)
}

fn file_name(path: &std::path::Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into())
}

/// A key press, or what egui makes of one (text, copy, paste).
fn is_key_press(event: &egui::Event) -> bool {
    use egui::Event::*;
    matches!(event, Key { pressed: true, .. } | Text(_) | Copy | Cut | Paste(_))
}

/// Undo, redo, save, create, duplicate and delete from the keyboard.
fn shortcuts<A: EditorApp>(
    ui: &mut egui::Ui,
    app: &mut A,
    panels: &mut Panels,
    requests: &mut Requests,
) {
    use egui::{Key, KeyboardShortcut, Modifiers};
    let command = |key| KeyboardShortcut::new(Modifiers::COMMAND, key);
    let typing = ui.ctx().egui_wants_keyboard_input();
    // Rename the selection: Ctrl/Cmd+I, or F2. Not over an asset tool,
    // where I is the Tilemap eyedropper.
    let over_tool = panels.tool_hover.is_some_and(|t| t.is_tool());
    let rename = !typing
        && !over_tool
        && ui.input_mut(|i| {
            i.consume_shortcut(&command(Key::I)) || i.consume_key(Modifiers::NONE, Key::F2)
        });
    if rename
        && let Some(id) = panels.selected
        && let Some(scene) = app.scene()
    {
        panels.hierarchy.rename = Rename::start(scene, id);
    }
    let (new_empty, new_child) = ui.input_mut(|i| {
        let shift_n = KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::N);
        let child = KeyboardShortcut::new(Modifiers::ALT | Modifiers::SHIFT, Key::N);
        let child = !typing && i.consume_shortcut(&child);
        let empty =
            !typing && (i.consume_shortcut(&shift_n) || i.consume_shortcut(&command(Key::N)));
        (empty, child)
    });
    if new_empty {
        panels.create = Some(CreateRequest { item: None, parent: None });
    } else if new_child && let Some(parent) = panels.selected {
        panels.create = Some(CreateRequest { item: None, parent: Some(parent) });
    }
    let (copy, cut, paste) = ui.input_mut(|i| {
        if typing {
            return (false, false, false);
        }
        // egui turns the platform's copy, cut and paste keys into events.
        let mut found = (false, false, false);
        i.events.retain(|e| match e {
            egui::Event::Copy => {
                found.0 = true;
                false
            }
            egui::Event::Cut => {
                found.1 = true;
                false
            }
            egui::Event::Paste(_) => {
                found.2 = true;
                false
            }
            _ => true,
        });
        found
    });
    let (redo, undo, save, duplicate, delete) = ui.input_mut(|i| {
        let redo = i.consume_shortcut(&KeyboardShortcut::new(
            Modifiers::COMMAND | Modifiers::SHIFT,
            Key::Z,
        )) || i.consume_shortcut(&command(Key::Y));
        let undo = i.consume_shortcut(&command(Key::Z));
        let save = i.consume_shortcut(&command(Key::S));
        let duplicate = i.consume_shortcut(&command(Key::D));
        // Delete, or Backspace (Cmd+Backspace on a Mac).
        let delete = !typing
            && (i.key_pressed(Key::Delete)
                || i.consume_key(Modifiers::NONE, Key::Backspace)
                || i.consume_key(Modifiers::COMMAND, Key::Backspace));
        (redo, undo, save, duplicate, delete)
    });
    // Text fields keep their own undo while typing; an asset tool under
    // the pointer undoes its own edits.
    let tool = panels.tool_hover.filter(|t| t.is_tool());
    if let Some(tool) = tool.filter(|_| !typing) {
        let done = match (tool, undo, redo) {
            (Tab::Tilemap, true, _) => panels.painter.undo(),
            (Tab::Tilemap, _, true) => panels.painter.redo(),
            (Tab::Sprites, true, _) => panels.slicer.undo(),
            (Tab::Sprites, _, true) => panels.slicer.redo(),
            (Tab::Animation, true, _) => panels.anim.undo(),
            (Tab::Animation, _, true) => panels.anim.redo(),
            (Tab::Particles, true, _) => panels.particles.undo(),
            (Tab::Particles, _, true) => panels.particles.redo(),
            (Tab::Material, true, _) => panels.material.undo(),
            (Tab::Material, _, true) => panels.material.redo(),
            (Tab::Lighting, true, _) => panels.lighting.undo(),
            (Tab::Lighting, _, true) => panels.lighting.redo(),
            _ => false,
        };
        if done {
            panels.status = Some(format!("{} in {tool:?}", if undo { "Undid" } else { "Redid" }));
        }
    } else {
        requests.undo |= undo && !typing;
        requests.redo |= redo && !typing;
    }
    requests.save |= save;
    let Some(scene) = app.scene_mut() else { return };
    let selected = panels.selected.filter(|id| scene.contains(*id));
    if (copy || cut)
        && !over_tool
        && let Some(id) = selected
    {
        panels.clipboard = Some((scene.clone(), id));
        let name = scene.object(id).map(|o| o.name.clone()).unwrap_or_default();
        // The paste key only reaches the editor while the system clipboard
        // holds some text, so leave the name there.
        ui.ctx().copy_text(name.clone());
        panels.status = Some(format!("Copied {name}"));
        if cut {
            scene.despawn(id);
            panels.selected = None;
            panels.edit_label = Some("Cut".into());
        }
        return;
    }
    if paste
        && !over_tool
        && let Some((src, from)) = &panels.clipboard
    {
        // Beside the selection, or at the top level.
        let parent = selected.and_then(|id| scene.parent(id));
        if let Some(&(_, copy)) = scene.copy_tree_from(src, *from, parent).first() {
            panels.selected = Some(copy);
            panels.edit_label = Some("Paste".into());
        }
        return;
    }
    if let Some(id) = selected {
        if duplicate {
            panels.selected = scene.duplicate(id);
            panels.edit_label = Some("Duplicate".into());
        } else if delete {
            scene.despawn(id);
            panels.selected = None;
            panels.edit_label = Some("Delete".into());
        }
    }
}

/// Where Scene → New Scene puts a scene: beside the open one, else in the
/// asset folder's `scenes/`. `None` when there's nowhere to write.
fn new_scene_box<A: EditorApp>(app: &A) -> Option<NewScene> {
    let assets = app.assets().and_then(|db| db.root());
    let dir = app
        .scene_path()
        .and_then(|path| Some(path.parent()?.to_owned()))
        .or_else(|| Some(assets?.join("scenes")))?;
    let label = scenes::folder_label(&dir, assets);
    Some(NewScene::new(dir, label))
}

/// The New Scene box and the "Save changes?" question, while either is up.
fn scene_dialogs<A: EditorApp>(
    ctx: &egui::Context,
    app: &A,
    panels: &mut Panels,
    requests: &mut Requests,
) {
    if let Some(state) = &mut panels.new_scene {
        match scenes::new_scene_window(ctx, state) {
            Answer::Done(path) => {
                requests.new_scene = Some(path);
                panels.new_scene = None;
            }
            Answer::Cancelled => panels.new_scene = None,
            Answer::Waiting => {}
        }
    }
    if panels.pending_switch.is_some() {
        let name = app.scene_path().map_or_else(|| "The scene".into(), |p| file_name(&p));
        let answer = scenes::save_prompt(ctx, &name);
        if answer != Answer::Waiting {
            panels.switch_answer = Some(answer);
        }
    }
}

/// The toolbar's view of the editor's undo and file state.
struct ToolbarState<'a> {
    history: &'a mut History,
    stashed_history: &'a mut Option<History>,
    dirty: bool,
    dirty_at_play: &'a mut bool,
    dock: &'a mut DockState<Tab>,
}

/// Every tab, ticked when open: choosing one opens or focuses it. Reset
/// Layout goes back to the default.
fn window_menu(ui: &mut egui::Ui, dock: &mut DockState<Tab>) {
    ui.menu_button("Window", |ui| {
        for row in layout::TABS {
            let open = dock.find_tab(&row.tab).is_some();
            let label = format!("{}  {}", if open { "✔" } else { "   " }, row.title);
            if ui.button(label).clicked() {
                layout::open_tab(dock, row.tab);
                ui.close();
            }
        }
        ui.separator();
        if ui.button("Reset Layout").clicked() {
            *dock = layout::default_layout();
            ui.close();
        }
    });
}

/// Play, Pause, Step, Stop, the time scale, undo and redo, and the Scene,
/// GameObject and Window menus.
fn toolbar<A: EditorApp>(
    ui: &mut egui::Ui,
    app: &mut A,
    play: &mut PlayControl<A::Snapshot>,
    panels: &mut Panels,
    state: ToolbarState,
    requests: &mut Requests,
) {
    let mode = play.mode();
    let mut frame = egui::Frame::side_top_panel(ui.style());
    if mode != PlayMode::Edit {
        frame = frame.fill(PLAY_TINT.gamma_multiply(0.55));
    }
    egui::Panel::top("toolbar").frame(frame).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.menu_button("Scene", |ui| {
                let new_scene = app.new_scene_text().and_then(|_| new_scene_box(app));
                let can_create = new_scene.is_some() && !play.in_run();
                if ui.add_enabled(can_create, egui::Button::new("New Scene…")).clicked() {
                    panels.new_scene = new_scene;
                    ui.close();
                }
                let can_save = app.scene_path().is_some() && !play.in_run();
                if ui.add_enabled(can_save, egui::Button::new("Save  (Ctrl+S)")).clicked() {
                    requests.save = true;
                    ui.close();
                }
                ui.separator();
                ui.label(egui::RichText::new("Open").weak());
                for path in app.scene_files() {
                    if ui.button(file_name(&path)).clicked() {
                        requests.open = Some(path);
                        ui.close();
                    }
                }
            });
            ui.menu_button("GameObject", |ui| {
                let items = std::mem::take(&mut panels.create_items);
                create::menu(ui, &items, None, &mut panels.create);
                if let Some(selected) = panels.selected {
                    ui.separator();
                    ui.menu_button("Create as child of selection", |ui| {
                        create::menu(ui, &items, Some(selected), &mut panels.create);
                    });
                }
                panels.create_items = items;
            });
            window_menu(ui, state.dock);
            let asked = app.toolbar_ui(ui);
            requests.save |= asked.save_scene;
            requests.quit |= asked.quit;
            let undo = state.history.can_undo().map(|l| format!("Undo {l}"));
            let redo = state.history.can_redo().map(|l| format!("Redo {l}"));
            if ui
                .add_enabled(undo.is_some(), egui::Button::new("Undo"))
                .on_hover_text(undo.unwrap_or_else(|| "Nothing to undo".into()) + "  (Ctrl+Z)")
                .clicked()
            {
                requests.undo = true;
            }
            if ui
                .add_enabled(redo.is_some(), egui::Button::new("Redo"))
                .on_hover_text(redo.unwrap_or_else(|| "Nothing to redo".into()) + "  (Ctrl+Y)")
                .clicked()
            {
                requests.redo = true;
            }
            ui.separator();
            let playing = mode == PlayMode::Playing;
            let mut enter_run = |play: &mut PlayControl<A::Snapshot>, app: &mut A, step: bool| {
                if !play.in_run() {
                    // Edits made while playing get their own history, and
                    // go with the run when it stops.
                    *state.stashed_history = Some(std::mem::take(state.history));
                    *state.dirty_at_play = state.dirty;
                    requests.run_changed = true;
                }
                if step { play.step(|| app.snapshot()) } else { play.play(|| app.snapshot()) }
            };
            // The play controls, as one group of toggles.
            let control = |icon: &str, on: bool| {
                let text = egui::RichText::new(icon).size(14.0);
                let text = if on { text.color(Color32::WHITE) } else { text };
                egui::Button::new(text)
                    .selected(on)
                    .min_size(egui::vec2(30.0, 22.0))
                    .corner_radius(4)
            };
            // Close together, lit in the accent when on (put back after).
            let spacing = ui.spacing().item_spacing.x;
            let fill = ui.visuals().selection.bg_fill;
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.visuals_mut().selection.bg_fill = crate::theme::ACCENT;
            {
                if ui
                    .add_enabled(!playing, control("▶", playing))
                    .on_hover_text(if mode == PlayMode::Paused { "Resume" } else { "Play" })
                    .on_disabled_hover_text("Playing")
                    .clicked()
                {
                    enter_run(play, app, false);
                    log::info!("play");
                }
                if ui
                    .add_enabled(play.in_run(), control("⏸", mode == PlayMode::Paused))
                    .on_hover_text("Pause")
                    .clicked()
                    && playing
                {
                    play.pause();
                }
                if ui.add(control("⏭", false)).on_hover_text("Step one fixed tick").clicked() {
                    enter_run(play, app, true);
                }
                let stop = ui
                    .add_enabled(play.in_run(), control("⏹", false))
                    .on_hover_text("Stop, and go back to the scene as it was before Play")
                    .clicked();
                if (stop || asked.stop_play)
                    && let Some(snapshot) = play.stop()
                {
                    app.restore(snapshot);
                    if let Some(stashed) = state.stashed_history.take() {
                        *state.history = stashed;
                    }
                    requests.run_changed = true;
                    log::info!("stop: restored the state from before Play");
                }
            }
            ui.spacing_mut().item_spacing.x = spacing;
            ui.visuals_mut().selection.bg_fill = fill;
            ui.separator();
            if ui
                .selectable_label(panels.game_fullscreen, "⛶ Fullscreen")
                .on_hover_text("Game view fills the screen  (F11)")
                .clicked()
            {
                panels.toggle_fullscreen();
            }
            ui.checkbox(&mut panels.fill_view, "Fill").on_hover_text(
                "Scale the Scene view (and the Game view's Free Aspect) to fill its \
                 space even when no whole-number scale fits (pixels may be slightly uneven). Off: crisp pixels, \
                 with borders where the space isn't a multiple of the view.",
            );
            let mut scale = play.scale();
            egui::ComboBox::from_id_salt("time scale")
                .selected_text(format!("{scale}x"))
                .width(52.0)
                .show_ui(ui, |ui| {
                    for s in TIME_SCALES {
                        ui.selectable_value(&mut scale, s, format!("{s}x"));
                    }
                })
                .response
                .on_hover_text("Time scale");
            play.set_scale(scale);
            // Mode, scene and status, from the right edge.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (text, fill) = match mode {
                    PlayMode::Edit => ("EDIT", Color32::from_gray(70)),
                    PlayMode::Playing => ("PLAYING", crate::theme::ACCENT),
                    PlayMode::Paused => ("PAUSED", Color32::from_rgb(190, 130, 40)),
                };
                egui::Frame::new()
                    .fill(fill)
                    .corner_radius(4)
                    .inner_margin(egui::Margin::symmetric(8, 2))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(text).strong().size(11.0).color(Color32::WHITE),
                        );
                    });
                if let Some(path) = app.scene_path() {
                    let dirty = if play.in_run() { *state.dirty_at_play } else { state.dirty };
                    let name = format!("{}{}", file_name(&path), if dirty { " •" } else { "" });
                    ui.label(egui::RichText::new(name).strong()).on_hover_text(if dirty {
                        format!("{}\nUnsaved changes", path.display())
                    } else {
                        path.display().to_string()
                    });
                }
                if let Some(status) = &panels.status {
                    ui.add(egui::Label::new(egui::RichText::new(status).weak()).truncate());
                }
            });
        });
    });
}

struct Viewer<'a, A: EditorApp> {
    app: &'a mut A,
    play: &'a PlayControl<A::Snapshot>,
    panels: &'a mut Panels,
    /// The Scene and Game tabs' frames in egui and their sizes in pixels.
    scene_texture: Option<(egui::TextureId, (u32, u32))>,
    game_texture: Option<(egui::TextureId, (u32, u32))>,
    /// The Scene frame is sampled smoothly, so it's resized to fill.
    scene_smooth: bool,
    /// The game's window size, for the Game tab's aspect menu.
    game_window: Option<(u32, u32)>,
    window: &'a Window,
    renderer: &'a mut Renderer,
    pads: &'a Pads,
    event_loop: &'a ActiveEventLoop,
    registry: Option<&'a ComponentRegistry>,
    assets: Option<&'static reign_assets::AssetDb>,
    prefabs: Option<&'a reign_assets::Prefabs>,
    /// The prefab being edited in Prefab Mode.
    prefab_mode: Option<&'a str>,
    dirty: bool,
    /// Collision layers' names, for the Inspector.
    layer_names: &'a [String],
    /// The project's tags, for the Inspector.
    tag_names: &'a [String],
}

impl<A: EditorApp> Viewer<'_, A> {
    /// The tilemap the selected object draws, else the scene's first.
    fn scene_tilemap(&self) -> Option<reign_assets::Guid> {
        let scene = self.app.scene()?;
        self.panels
            .selected
            .and_then(|id| self.app.tilemap_of(id))
            .or_else(|| scene.walk().into_iter().find_map(|id| self.app.tilemap_of(id)))
    }
}

impl<A: EditorApp> TabViewer for Viewer<'_, A> {
    type Tab = Tab;

    fn title(&mut self, tab: &mut Tab) -> egui::WidgetText {
        let dirty = match tab {
            Tab::Tilemap => self.panels.painter.editing().is_some_and(|(_, d)| d),
            Tab::Sprites => self.panels.slicer.editing().is_some_and(|(_, d)| d),
            Tab::Animation => self.panels.anim.editing().is_some_and(|(_, d)| d),
            Tab::Particles => self.panels.particles.editing().is_some_and(|(_, d)| d),
            Tab::Lighting => self.panels.lighting.editing().is_some_and(|(_, d)| d),
            Tab::Material => self.panels.material.editing().is_some_and(|(_, d)| d),
            _ => false,
        };
        format!("{}{}", tab.info().title, if dirty { "*" } else { "" }).into()
    }

    fn id(&mut self, tab: &mut Tab) -> egui::Id {
        egui::Id::new(*tab)
    }

    fn is_closeable(&self, tab: &Tab) -> bool {
        tab.info().closable
    }

    fn scroll_bars(&self, tab: &Tab) -> [bool; 2] {
        match tab {
            Tab::Scene | Tab::Game | Tab::Console | Tab::Project | Tab::Canvas => [false, false],
            Tab::Tilemap
            | Tab::Sprites
            | Tab::Animation
            | Tab::Particles
            | Tab::Lighting
            | Tab::Material => [false, false],
            _ => [false, true],
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Tab) {
        let _t = reign_profile::scope(match tab {
            Tab::Scene => "editor: Scene tab",
            Tab::Game => "editor: Game tab",
            Tab::Hierarchy => "editor: Hierarchy tab",
            Tab::Inspector => "editor: Inspector tab",
            Tab::Project => "editor: Project tab",
            Tab::Console => "editor: Console tab",
            _ => "editor: other tabs",
        });
        match tab {
            Tab::Scene => self.scene_view(ui),
            Tab::Game if self.prefab_mode.is_some() => {
                ui.centered_and_justified(|ui| {
                    ui.weak("Leave Prefab Mode to play");
                });
            }
            Tab::Game => self.game_view(ui),
            Tab::Hierarchy => match self.app.scene_mut() {
                Some(scene) => {
                    if let Some(name) = self.prefab_mode {
                        // Back and Save are on the Scene tab's bar.
                        ui.label(egui::RichText::new(format!("Prefab: {name}")).strong());
                        ui.separator();
                    }
                    if let Some(label) = hierarchy::hierarchy(
                        ui,
                        scene,
                        &mut self.panels.selected,
                        true,
                        &self.panels.create_items,
                        &mut self.panels.create,
                        &mut self.panels.hierarchy,
                    ) {
                        self.panels.edit_label = Some(label);
                    }
                    // Double-clicked UI opens in the Canvas tab.
                    if std::mem::take(&mut self.panels.hierarchy.open)
                        && let Some(id) = self.panels.selected
                        && let Some(canvas) = self.app.ui_canvas_of(id)
                    {
                        self.panels.canvas.show(canvas, None);
                        self.panels.open_canvas_tab = true;
                    }
                }
                None => {
                    ui.weak("This app has no scene.");
                }
            },
            Tab::Inspector
                if self.panels.inspect_asset && self.panels.project.selected.is_some() =>
            {
                if let (Some(db), Some(guid)) = (self.assets, self.panels.project.selected) {
                    assets_ui::inspector(ui, db, &mut self.panels.project, guid);
                }
            }
            Tab::Inspector => {
                let can_create_component = self.app.can_create_component();
                match (self.panels.selected, self.app.scene_mut()) {
                    (Some(id), Some(scene)) => {
                        if self.play.in_run() {
                            ui.weak("Changes made while playing are discarded on Stop.");
                        }
                        let info = match (self.prefabs, self.assets) {
                            (Some(p), Some(db)) => prefab_ui::info(scene, id, &p.with(db), db),
                            _ => None,
                        };
                        let lookups = inspector::Lookups {
                            registry: self.registry,
                            assets: self.assets,
                            prefab: info.as_ref(),
                            layers: self.layer_names,
                            tags: self.tag_names,
                            can_create_component,
                        };
                        let action = inspector::inspector(ui, scene, id, true, lookups);
                        match action {
                            Some(inspector::Action::Edit(label)) => {
                                self.panels.edit_label = Some(label)
                            }
                            Some(inspector::Action::Prefab(a)) => {
                                self.panels.prefab_action = Some(a)
                            }
                            Some(inspector::Action::AddTag(tag)) => match self.app.add_tag(&tag) {
                                Ok(()) => log::info!("added the tag {tag:?} to the project"),
                                Err(e) => log::error!("couldn't add the tag {tag:?}: {e}"),
                            },
                            Some(inspector::Action::NewComponent(name)) => {
                                self.app.create_component(&name)
                            }
                            Some(inspector::Action::Anchors(id, min, max))
                                if self.app.set_ui_anchors(id, min, max) =>
                            {
                                self.panels.edit_label = Some("Anchor preset".into());
                            }
                            Some(inspector::Action::Anchors(..)) | None => {}
                        }
                    }
                    _ => {
                        ui.weak("Select an object in the Hierarchy or the Scene view.");
                    }
                }
            }
            Tab::Canvas => {
                if self.play.in_run() {
                    ui.weak("Playing: changes here are discarded on Stop.");
                }
                let window = self.app.game_window_size();
                let assets = self.assets;
                if let Some(label) = crate::canvas_tab::ui(
                    ui,
                    &mut *self.app,
                    &mut self.panels.canvas,
                    &mut self.panels.selected,
                    window,
                    assets,
                ) {
                    self.panels.edit_label = Some(label);
                }
            }
            Tab::Debug => {
                let view = self.panels.game_rect_px(ui.ctx().pixels_per_point());
                let mut ctx =
                    Ctx::hosted(self.window, self.renderer, self.pads, self.event_loop, view);
                self.app.debug_ui(&mut ctx, ui);
            }
            Tab::Console => console(ui, self.panels),
            Tab::Project
            | Tab::Tilemap
            | Tab::Sprites
            | Tab::Animation
            | Tab::Particles
            | Tab::Lighting
            | Tab::Material => {
                let Some(db) = self.assets else {
                    ui.weak("This app has no asset database.");
                    return;
                };
                if *tab == Tab::Tilemap {
                    if !self.panels.tilemap_was_visible
                        && let Some(guid) = self.scene_tilemap()
                    {
                        self.panels.painter.follow(db, guid);
                    }
                    self.panels.tilemap_visible = true;
                }
                let panels = &mut *self.panels;
                match tab {
                    Tab::Project => assets_ui::project(ui, db, &mut panels.project),
                    Tab::Tilemap => panels.painter.ui(ui, db, &mut panels.project.thumbs),
                    Tab::Sprites => panels.slicer.ui(ui, db, &mut panels.project.thumbs),
                    Tab::Particles => panels.particles.ui(ui, db, &mut panels.project.thumbs),
                    Tab::Lighting => panels.lighting.ui(ui, db),
                    Tab::Material => panels.material.ui(ui, db),
                    _ => panels.anim.ui(ui, db, &mut panels.project.thumbs),
                }
                if tab.is_tool() && ui.ui_contains_pointer() {
                    panels.tool_hover_now = Some(*tab);
                }
            }
        }
    }
}

impl<A: EditorApp> Viewer<'_, A> {
    /// The Scene tab: the scene through the editor's camera, centred, at
    /// whole-number scale where it fits and scaled down to fit where it
    /// doesn't. The scene tools work on it in every mode: click to select,
    /// drag to move, the camera controls.
    ///
    /// In Prefab Mode a bar over it names the prefab, with Back, Save and
    /// Auto Save, and it shows the prefab through Prefab Mode's camera.
    fn scene_view(&mut self, ui: &mut egui::Ui) {
        self.panels.scene_shown_now = true;
        if let Some(name) = self.prefab_mode {
            let clicks = prefab_ui::header(ui, name, self.dirty, &mut self.panels.prefab_auto_save);
            self.panels.prefab_back |= clicks.back;
            self.panels.prefab_save |= clicks.save;
        }
        if self.panels.drawn_scene.is_some() {
            let mut focus = false;
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut self.panels.scene_3d, false, "2D")
                    .on_hover_text("The mouse pans and zooms the 2D view");
                ui.selectable_value(&mut self.panels.scene_3d, true, "3D")
                    .on_hover_text("The mouse orbits an editor camera round the 3D objects");
                focus = ui
                    .add_enabled(self.panels.selected.is_some(), egui::Button::new("Focus (F)"))
                    .clicked();
                if ui.button("Reset view").clicked() {
                    self.panels.scene_camera = None;
                }
                if let Some(camera) = self.panels.scene_camera
                    && !self.panels.scene_3d
                {
                    ui.label(format!("{:.0}%", camera.zoom * 100.0));
                }
                self.app.scene_view_ui(ui);
                ui.separator();
                let tool = &mut self.panels.tool_3d;
                ui.selectable_value(tool, crate::Tool3D::Move, "Move (W)");
                ui.selectable_value(tool, crate::Tool3D::Rotate, "Rotate (E)");
                ui.selectable_value(tool, crate::Tool3D::Scale, "Scale (R)");
                if self.panels.scene_3d {
                    let space = self.panels.handle_space;
                    if ui
                        .button(space.label())
                        .on_hover_text(
                            "Move and rotate along the world's axes (Global) or the \
                             object's own (Local). Scale is always local. (X)",
                        )
                        .clicked()
                    {
                        self.panels.handle_space = space.toggled();
                    }
                    ui.weak("Hold right mouse to look, WASD/QE to fly").on_hover_text(
                        "Right mouse + move: look round · + WASD / Q E: fly \
                             (Shift: faster, scroll: speed)\n\
                             Alt + left drag: orbit · Middle or Space + drag: pan · \
                             Scroll: zoom\n\
                             Click: select · F or double-click in the Hierarchy: frame · \
                             Ctrl/Cmd + drag a handle: snap\n\
                             The corner gizmo: click an axis to look along it, the \
                             middle for perspective or isometric",
                    );
                } else {
                    ui.weak(
                        "Right/Middle/Space-drag: pan · Scroll: zoom · Drag object: use the tool",
                    )
                    .on_hover_text(
                        "Move drags it · Rotate turns it about its position · Scale \
                             stretches it evenly (each axis in the Inspector) · Ctrl: snap",
                    );
                }
            });
            let keys = (self.panels.scene_focused || ui.ui_contains_pointer())
                && !ui.ctx().egui_wants_keyboard_input();
            let keys = keys && !self.panels.flying;
            focus |= keys && ui.input(|i| i.key_pressed(egui::Key::F));
            focus |= std::mem::take(&mut self.panels.hierarchy.frame);
            if keys && !self.panels.scene_3d {
                if ui.input(|i| i.key_pressed(egui::Key::W)) {
                    self.panels.tool_3d = crate::Tool3D::Move;
                }
                if ui.input(|i| i.key_pressed(egui::Key::E)) {
                    self.panels.tool_3d = crate::Tool3D::Rotate;
                }
                if ui.input(|i| i.key_pressed(egui::Key::R)) {
                    self.panels.tool_3d = crate::Tool3D::Scale;
                }
            }
            if keys && self.panels.scene_3d {
                if ui.input(|i| i.key_pressed(egui::Key::W)) {
                    self.panels.tool_3d = crate::Tool3D::Move;
                }
                if ui.input(|i| i.key_pressed(egui::Key::E)) {
                    self.panels.tool_3d = crate::Tool3D::Rotate;
                }
                if ui.input(|i| i.key_pressed(egui::Key::R)) {
                    self.panels.tool_3d = crate::Tool3D::Scale;
                }
                if ui.input(|i| i.key_pressed(egui::Key::X)) {
                    self.panels.handle_space = self.panels.handle_space.toggled();
                }
            }
            if focus
                && let (Some(camera), Some(scene), Some(id)) =
                    (self.panels.scene_camera, self.app.scene(), self.panels.selected)
                && scene.contains(id)
            {
                let mut to = camera;
                if !self.panels.scene_3d {
                    to.focus(gizmo::world_box(scene, id));
                } else if let Some((centre, radius)) = self.app.object_3d(id) {
                    to.orbit.focus(centre, radius);
                }
                self.panels.view_anim = Some((camera, to, Instant::now()));
            }
            // Glide, easing out, rather than jump.
            if let Some((from, to, began)) = self.panels.view_anim {
                let t = (began.elapsed().as_secs_f32() / VIEW_GLIDE).min(1.0);
                let eased = 1.0 - (1.0 - t).powi(3);
                self.panels.scene_camera = Some(from.lerp(&to, eased));
                if t >= 1.0 {
                    self.panels.view_anim = None;
                }
            }
        } else {
            self.panels.view_anim = None;
            self.panels.flying = false;
        }
        let space = ui.available_rect_before_wrap();
        ui.painter().rect_filled(space, 0.0, Color32::BLACK);
        self.panels.scene_space = Some(space);
        if self.prefab_mode.is_some() && self.panels.drawn_scene.is_none() {
            // Never the scene's last frame under the prefab's name.
            if self.panels.prefab_undrawn {
                ui.painter().text(
                    space.center(),
                    egui::Align2::CENTER_CENTER,
                    "This app can't draw Prefab Mode",
                    egui::FontId::proportional(14.0),
                    Color32::GRAY,
                );
            }
            return;
        }
        let Some((id, (w, h))) = self.scene_texture else { return };
        let ppp = ui.ctx().pixels_per_point();
        // Drawn at the Game tab's scale while both show: then it's resized
        // to fill its own space.
        let rect = image_rect(space, Vec2::new(w as f32, h as f32) / ppp, self.scene_smooth, ppp);
        let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        ui.painter().image(id, rect, uv, Color32::WHITE);
        if self.panels.scene_focused {
            ui.painter().rect_stroke(
                rect.expand(1.0),
                0.0,
                Stroke::new(1.0, ui.visuals().selection.stroke.color),
                egui::StrokeKind::Outside,
            );
        }
        self.panels.scene_image = Some(rect);
        let playing = self.play.mode() == PlayMode::Playing;
        // The scene tools work in every mode: while the game runs they
        // select and move its live objects (Stop puts them back).
        let response = ui.interact(rect, ui.id().with("scene view"), Sense::click_and_drag());
        ui.allocate_rect(space, Sense::hover());
        let map = match self.panels.drawn_scene {
            Some(view) => Some(ViewMap { image: rect, origin: view.origin, zoom: view.zoom }),
            // An app without an editor camera: the game's frame.
            None => self.app.view_origin().map(|origin| ViewMap {
                image: rect,
                origin,
                zoom: self.app.view_zoom(),
            }),
        };
        let space_held = ui.input(|i| i.key_down(egui::Key::Space));
        let alt_held = ui.input(|i| i.modifiers.alt);
        let three_d = self.panels.scene_3d;
        let scene_tools = self.panels.drawn_scene.is_some();
        // Right mouse held on the 3D view flies (from the press, so a key
        // pressed before the mouse moves already flies); in 2D it pans.
        let secondary_down = ui.input(|i| i.pointer.secondary_down());
        let flying = scene_tools
            && three_d
            && secondary_down
            && (self.panels.flying || response.is_pointer_button_down_on());
        if !flying {
            self.panels.fly_held = 0.0;
            self.panels.fly_look = (0.0, 0.0);
        }
        self.panels.flying = flying;
        let panning = scene_tools
            && (response.dragged_by(egui::PointerButton::Middle)
                || (!three_d && response.dragged_by(egui::PointerButton::Secondary))
                || (space_held && response.dragged_by(egui::PointerButton::Primary)));
        let orbiting =
            scene_tools && three_d && alt_held && response.dragged_by(egui::PointerButton::Primary);
        let pointer = response.hover_pos().or(response.interact_pointer_pos());
        let over_gizmo = scene_tools
            && three_d
            && pointer.is_some_and(|p| crate::scene_view::over_axis_gizmo(rect, p));
        let mut picked = false;
        // The selection's 3D handles, which win over picking and 2D moves.
        let tool = self.panels.tool_3d;
        // Scale is always along the object's own axes; move and rotate
        // follow the Global / Local switch.
        let local =
            tool == crate::Tool3D::Scale || self.panels.handle_space == crate::HandleSpace::Local;
        let handles = match (three_d && scene_tools, self.panels.selected, self.panels.scene_camera)
        {
            (true, Some(id), Some(camera)) => self.app.object_3d(id).map(|(centre, _)| {
                let axes = local
                    .then(|| self.app.axes_3d(id))
                    .flatten()
                    .unwrap_or(crate::handles3d::WORLD_AXES);
                (id, crate::handles3d::Handles::new(&camera.orbit, centre, axes, rect))
            }),
            _ => None,
        };
        let snapping = ui.input(|i| i.modifiers.command);
        let hot = match (&handles, self.panels.handle_drag) {
            (_, Some(drag)) => Some(drag.axis),
            (Some((_, h)), None) if !alt_held && !space_held && !flying && !over_gizmo => {
                pointer.and_then(|p| h.hit(tool, p))
            }
            _ => None,
        };
        // The selection's bounds, under its handles.
        if three_d
            && scene_tools
            && let (Some(id), Some(camera)) = (self.panels.selected, self.panels.scene_camera)
            && let Some(corners) = self.app.box_3d(id)
        {
            crate::scene_view::outline_box(
                ui.painter(),
                rect,
                &camera.orbit,
                &corners,
                Color32::from_rgb(255, 150, 40),
            );
        }
        let mut handling = over_gizmo;
        if let Some((id, h)) = &handles {
            let id = *id;
            if response.drag_started_by(egui::PointerButton::Primary)
                && let (Some(axis), Some(p)) = (hot, response.interact_pointer_pos())
            {
                let world_axis = h.axis(axis);
                self.panels.handle_drag = Some(crate::handles3d::HandleDrag {
                    object: id,
                    tool,
                    axis,
                    world_axis,
                    start: p,
                    last_angle: h.angle(p),
                    turned: 0.0,
                });
                match tool {
                    crate::Tool3D::Move => self.app.move_3d(id, true, [0.0; 3]),
                    crate::Tool3D::Rotate => self.app.rotate_3d(id, true, world_axis, 0.0),
                    crate::Tool3D::Scale => self.app.scale_3d(id, true, [1.0; 3]),
                };
            }
            if let Some(mut drag) = self.panels.handle_drag
                && drag.object == id
                && let Some(p) = response.interact_pointer_pos()
            {
                handling = true;
                let a = drag.world_axis;
                let changed = match drag.tool {
                    crate::Tool3D::Move => {
                        let units = h.moved_along(drag.axis, p - drag.start);
                        let units = crate::handles3d::move_units(units, snapping);
                        self.app.move_3d(id, false, a.map(|v| v * units))
                    }
                    crate::Tool3D::Rotate => {
                        let angle = h.angle(p);
                        drag.turned += crate::handles3d::angle_step(drag.last_angle, angle);
                        drag.last_angle = angle;
                        self.panels.handle_drag = Some(drag);
                        let radians = drag.turned * h.turn_sign(drag.axis);
                        let radians = crate::handles3d::turn_radians(radians, snapping);
                        self.app.rotate_3d(id, false, a, radians)
                    }
                    crate::Tool3D::Scale => {
                        let factor = h.scale_factor(drag.axis, p - drag.start);
                        let factors = crate::handles3d::scale_factors(drag.axis, factor, snapping);
                        self.app.scale_3d(id, false, factors)
                    }
                };
                if changed {
                    self.panels.edit_label = Some(match drag.tool {
                        crate::Tool3D::Move => "Move".into(),
                        crate::Tool3D::Rotate => "Rotate".into(),
                        crate::Tool3D::Scale => "Scale".into(),
                    });
                }
            }
            h.draw(ui.painter(), tool, hot);
        }
        if self.panels.handle_drag.is_some() && !response.dragged() {
            self.panels.handle_drag = None;
        }
        handling |= hot.is_some();
        if scene_tools && let Some(camera) = &mut self.panels.scene_camera {
            let delta = ui.input(|i| i.pointer.delta());
            if panning || orbiting || flying {
                self.panels.view_anim = None;
            }
            if flying {
                let (dx, dy) = std::mem::take(&mut self.panels.fly_look);
                camera.orbit.look(Vec2::new(dx, dy) * 0.6);
                let (dt, fly) = ui.input(|i| {
                    let key = |k| i.key_down(k) as i32 as f32;
                    use egui::Key::{A, D, E, Q, S, W};
                    let fly =
                        (key(D) - key(A), key(E) - key(Q), key(W) - key(S), i.modifiers.shift);
                    (i.stable_dt.min(0.1), fly)
                });
                let (right, up, forward, fast) = fly;
                if right != 0.0 || up != 0.0 || forward != 0.0 {
                    // Up to four times faster after two seconds held.
                    self.panels.fly_held += dt;
                    let ramp = 1.0 + 1.5 * self.panels.fly_held.min(2.0);
                    let step = self.panels.fly_speed * ramp * if fast { 3.0 } else { 1.0 } * dt;
                    let length = (right * right + up * up + forward * forward).sqrt();
                    let k = step / length;
                    camera.orbit.fly(right * k, up * k, forward * k);
                } else {
                    self.panels.fly_held = 0.0;
                }
                let scroll = ui.input(|i| i.smooth_scroll_delta.y);
                if scroll != 0.0 {
                    self.panels.fly_speed =
                        (self.panels.fly_speed * (scroll * 0.004).exp()).clamp(0.1, 1000.0);
                    self.panels.fly_speed_shown = Some(Instant::now());
                }
            }
            if panning || orbiting {
                match (three_d, orbiting) {
                    (true, true) => camera.orbit.orbit(delta),
                    (true, false) => camera.orbit.pan(delta, rect),
                    _ => camera.pan(delta, rect),
                }
                self.panels.drag = None;
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            }
            if response.hovered() && !flying {
                let scroll = ui.input(|i| i.smooth_scroll_delta.y);
                if scroll != 0.0
                    && let Some(p) = response.hover_pos()
                {
                    self.panels.view_anim = None;
                    let factor = (scroll * 0.003).exp();
                    if three_d {
                        camera.orbit.dolly(factor);
                    } else {
                        camera.zoom_at(factor, (p - rect.min) / rect.size());
                    }
                }
            }
            // A click on a 3D object selects it, over anything 2D there.
            if three_d
                && !alt_held
                && !space_held
                && !handling
                && !flying
                && response.clicked()
                && let Some(p) = response.interact_pointer_pos()
            {
                let uv = (p - rect.min) / rect.size();
                let at = (uv.x * VIEW_WIDTH as f32, uv.y * VIEW_HEIGHT as f32);
                let (origin, dir) = camera.orbit.ray(at);
                let hit = match self.app.pick_3d(origin, dir) {
                    // The app picks by the meshes themselves.
                    Some(hit) => hit,
                    None => self.app.scene().and_then(|scene| {
                        let spheres: Vec<_> = scene
                            .ids()
                            .filter_map(|id| self.app.object_3d(id).map(|(c, r)| (id, c, r)))
                            .collect();
                        camera.orbit.pick(at, spheres)
                    }),
                };
                if let Some(id) = hit {
                    self.panels.selected = Some(id);
                    picked = true;
                }
            }
        }
        if scene_tools
            && three_d
            && let Some(camera) = self.panels.scene_camera
        {
            let hover = if flying { None } else { pointer };
            let part = crate::scene_view::axis_gizmo(ui.painter(), rect, &camera.orbit, hover);
            if response.clicked()
                && let Some(part) = part
            {
                let mut to = camera;
                match part {
                    crate::scene_view::GizmoPart::Axis(axis) => to.orbit.align(axis),
                    crate::scene_view::GizmoPart::Middle => to.orbit.ortho = !to.orbit.ortho,
                }
                self.panels.view_anim = Some((camera, to, Instant::now()));
            }
            if flying {
                ui.ctx().set_cursor_icon(egui::CursorIcon::None);
            }
            if let Some(shown) = self.panels.fly_speed_shown {
                if shown.elapsed() < Duration::from_millis(1200) {
                    let text = format!("Fly speed {:.1}", self.panels.fly_speed);
                    let at = rect.center_bottom() - Vec2::new(0.0, 24.0);
                    let galley = ui.painter().layout_no_wrap(
                        text,
                        egui::FontId::proportional(14.0),
                        Color32::WHITE,
                    );
                    let bg = Rect::from_center_size(at, galley.size() + Vec2::new(16.0, 8.0));
                    ui.painter().rect_filled(bg, 4.0, Color32::from_black_alpha(160));
                    ui.painter().galley(bg.min + Vec2::new(8.0, 4.0), galley, Color32::WHITE);
                } else {
                    self.panels.fly_speed_shown = None;
                }
            }
        }
        self.panels.view_map = map;
        if !playing
            && let (Some(map), Some(drag)) = (map, response.dnd_release_payload::<AssetDrag>())
            && let Some(p) = response.interact_pointer_pos().or(response.hover_pos())
        {
            let (x, y) = map.to_world(p);
            let at = (x.round() as i32, y.round() as i32);
            match self.app.create_from_asset(drag.guid, drag.sprite.as_deref(), at) {
                Some(id) => {
                    if self.prefab_mode.is_some()
                        && let Some(scene) = self.app.scene_mut()
                    {
                        prefab_ui::adopt(scene, id);
                    }
                    self.panels.selected = Some(id);
                    self.panels.edit_label = Some("Create from asset".into());
                }
                None => {
                    self.panels.status = Some("That asset doesn't make an object here".into());
                }
            }
        }
        if !playing && response.dnd_hover_payload::<AssetDrag>().is_some() {
            ui.painter().rect_stroke(
                rect,
                0.0,
                Stroke::new(2.0, Color32::from_rgb(120, 200, 120)),
                egui::StrokeKind::Inside,
            );
        }
        let free = !panning
            && !orbiting
            && !picked
            && !handling
            && !flying
            && !space_held
            && !(three_d && alt_held);
        // UI elements' rect tool first: it takes the pointer over UI.
        let ui_handled = match map.filter(|_| free && !three_d) {
            Some(map) => crate::rect_tool::interact(
                &response,
                &map,
                &mut crate::rect_tool::SceneHost(&mut *self.app),
                &mut self.panels.selected,
                &mut self.panels.ui_drag,
            ),
            None => None,
        };
        if ui_handled == Some(true) {
            self.panels.edit_label = Some("Move UI".into());
        }
        let ui_selected = self.panels.selected.and_then(|id| self.app.ui_rect(id)).is_some();
        if let Some(map) = map.filter(|_| !three_d) {
            let hover = response.hover_pos();
            let host = crate::rect_tool::SceneHost(&mut *self.app);
            let drag = self.panels.ui_drag.as_ref();
            crate::rect_tool::draw(ui.painter(), &map, &host, self.panels.selected, hover, drag);
        }
        let (Some(map), Some(scene)) = (map, self.app.scene_mut()) else { return };
        if free && ui_handled.is_none() {
            let snap = ui.input(|i| i.modifiers.command);
            let moved = gizmo::interact(
                &response,
                &map,
                scene,
                &mut self.panels.selected,
                &mut self.panels.drag,
                self.panels.tool_3d,
                snap,
            );
            if moved {
                let label = match self.panels.tool_3d {
                    crate::Tool3D::Move => "Move",
                    crate::Tool3D::Rotate => "Rotate",
                    crate::Tool3D::Scale => "Scale",
                };
                self.panels.edit_label = Some(label.into());
            }
        }
        let selected = self.panels.selected.filter(|_| !ui_selected);
        let tool = self.panels.tool_3d;
        gizmo::draw(ui.painter(), &map, scene, selected, response.hover_pos(), tool);
    }
}

impl<A: EditorApp> Viewer<'_, A> {
    /// The Game tab: the game's camera in every mode. Stopped, it shows
    /// the scene as it would start; playing, the game as it runs. Shown in
    /// the window shape its strip picks, with a tinted outline while the
    /// game runs (another while paused). Its clicks, keys and wheel are the
    /// game's while it plays (see `Session::route`).
    fn game_view(&mut self, ui: &mut egui::Ui) {
        self.panels.game_shown_now = true;
        let fullscreen = self.panels.game_fullscreen;
        if !fullscreen {
            self.game_strip(ui);
        }
        let space = ui.available_rect_before_wrap();
        ui.painter().rect_filled(space, 0.0, Color32::BLACK);
        self.panels.game_space = Some(space);
        let Some((id, (w, h))) = self.game_texture else { return };
        let ppp = ui.ctx().pixels_per_point();
        let rect = image_rect(space, Vec2::new(w as f32, h as f32) / ppp, false, ppp);
        // Scale magnifies about the middle; what spills over is cut off.
        let zoom = if fullscreen { 1.0 } else { self.panels.game_options.zoom };
        let rect = if zoom > 1.0 {
            let size = rect.size() * zoom;
            let min = ((rect.center() - size / 2.0) * ppp).round() / ppp;
            Rect::from_min_size(min, size)
        } else {
            rect
        };
        let shown = rect.intersect(space);
        let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        ui.painter().with_clip_rect(space).image(id, rect, uv, Color32::WHITE);
        let outline = match self.play.mode() {
            _ if fullscreen => None,
            PlayMode::Playing => Some(Stroke::new(2.0, PLAY_TINT)),
            PlayMode::Paused => Some(Stroke::new(2.0, PAUSE_TINT)),
            PlayMode::Edit if self.panels.game_focused => {
                Some(Stroke::new(1.0, ui.visuals().selection.stroke.color))
            }
            PlayMode::Edit => None,
        };
        if let Some(stroke) = outline {
            ui.painter().rect_stroke(shown, 0.0, stroke, egui::StrokeKind::Inside);
        }
        self.panels.game_image = Some(shown);
        let [x, y, vw, vh] = game_view::view_in_frame((w, h));
        self.panels.game_view = Some(Rect::from_min_size(
            rect.min + Vec2::new(x, y) * rect.size(),
            Vec2::new(vw, vh) * rect.size(),
        ));
        ui.interact(shown, ui.id().with("game view"), Sense::hover());
        ui.allocate_rect(space, Sense::hover());
        if self.panels.game_options.stats && !fullscreen {
            let objects = self.app.scene().map_or(0, |scene| scene.ids().count());
            let text = format!(
                "{:.0} fps · tick {} · {objects} objects",
                self.panels.frame_rate.fps(),
                self.panels.run_ticks
            );
            let painter = ui.painter().with_clip_rect(shown);
            let galley =
                painter.layout_no_wrap(text, egui::FontId::monospace(12.0), Color32::WHITE);
            let at = shown.min + Vec2::new(8.0, 8.0);
            let plate = Rect::from_min_size(at, galley.size() + Vec2::new(12.0, 6.0));
            painter.rect_filled(plate, 4.0, Color32::from_black_alpha(170));
            painter.galley(at + Vec2::new(6.0, 3.0), galley, Color32::WHITE);
        }
    }

    /// The Game tab's strip: aspect, scale, Maximize on Play and stats.
    fn game_strip(&mut self, ui: &mut egui::Ui) {
        let window = self.game_window;
        let options = &mut self.panels.game_options;
        let maximized = &mut self.panels.maximized;
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("game aspect")
                .selected_text(options.aspect.label(window))
                .show_ui(ui, |ui| {
                    for aspect in game_view::ASPECTS {
                        if aspect == game_view::Aspect::Window && window.is_none() {
                            continue;
                        }
                        ui.selectable_value(&mut options.aspect, aspect, aspect.label(window));
                    }
                })
                .response
                .on_hover_text(
                    "The window shape to show the game in. Free fills the tab; the \
                     others letterbox the game as the exported game would in a window \
                     that shape",
                );
            ui.label("Scale");
            ui.add(
                egui::Slider::new(&mut options.zoom, 1.0..=game_view::MAX_ZOOM)
                    .fixed_decimals(1)
                    .suffix("x"),
            )
            .on_hover_text("Magnify the middle of the Game view");
            let maximize = ui
                .toggle_value(&mut options.maximize_on_play, "Maximize on Play")
                .on_hover_text("Play fills the editor with the Game view until Stop");
            if maximize.changed() && !options.maximize_on_play {
                *maximized = false;
            }
            ui.toggle_value(&mut options.stats, "Stats")
                .on_hover_text("Frames a second, the tick of this run and the object count");
        });
    }
}

/// Where a frame of `size` points goes in `space`: centred, shrunk to fit
/// where it's bigger and, with `resize`, grown to fit where it's smaller;
/// on whole physical pixels so 1:1 stays crisp.
fn image_rect(space: Rect, mut size: Vec2, resize: bool, ppp: f32) -> Rect {
    if resize || size.x > space.width() || size.y > space.height() {
        size *= (space.width() / size.x).min(space.height() / size.y);
    }
    let min = ((space.center() - size / 2.0) * ppp).round() / ppp;
    Rect::from_min_size(min, size)
}

fn console(ui: &mut egui::Ui, panels: &mut Panels) {
    use log::Level;
    const LEVELS: [Level; 5] = [Level::Error, Level::Warn, Level::Info, Level::Debug, Level::Trace];
    ui.horizontal(|ui| {
        for level in LEVELS {
            ui.checkbox(&mut panels.levels[level as usize - 1], level.as_str());
        }
        ui.separator();
        if ui.button("Clear").clicked() {
            panels.console.clear();
        }
        ui.weak(format!("{} lines", panels.console.len()));
    });
    ui.separator();
    let levels = panels.levels;
    let lines = panels.console.lines(|l| levels[l.level as usize - 1]);
    let row = ui.text_style_height(&egui::TextStyle::Monospace);
    egui::ScrollArea::both().auto_shrink(false).stick_to_bottom(true).show_rows(
        ui,
        row,
        lines.len(),
        |ui, range| {
            for line in &lines[range] {
                let color = match line.level {
                    Level::Error => Color32::from_rgb(240, 100, 100),
                    Level::Warn => Color32::from_rgb(235, 190, 90),
                    Level::Info => ui.visuals().text_color(),
                    Level::Debug | Level::Trace => ui.visuals().weak_text_color(),
                };
                let text = format!(
                    "{:>8.3} {:<5} {}: {}",
                    line.time, line.level, line.target, line.message
                );
                let text = egui::RichText::new(text).monospace().color(color);
                ui.add(egui::Label::new(text).wrap_mode(egui::TextWrapMode::Extend));
            }
        },
    );
}

#[cfg(test)]
mod view_scale_tests {
    use super::game_view_scale;

    #[test]
    fn whole_number_scale_by_default() {
        assert_eq!(game_view_scale((1920, 1080), false), (3, false));
        assert_eq!(game_view_scale((1600, 900), false), (2, false), "bars: 1280x720 in 1600x900");
        assert_eq!(game_view_scale((1366, 768), false), (2, false));
        assert_eq!(game_view_scale((300, 200), false), (1, false));
    }

    #[test]
    fn fill_goes_one_up_and_shrinks_smoothly_only_when_needed() {
        // An exact fit stays crisp.
        assert_eq!(game_view_scale((1920, 1080), true), (3, false));
        assert_eq!(game_view_scale((2560, 1440), true), (4, false));
        // Width fits exactly on a 16:10 screen: bars above and below either way.
        assert_eq!(game_view_scale((1920, 1200), true), (3, false));
        // Otherwise the next scale up, shrunk onto the screen.
        assert_eq!(game_view_scale((1600, 900), true), (3, true));
        assert_eq!(game_view_scale((1366, 768), true), (3, true));
        // Ultrawide: the height fits 4x exactly, so the sides have bars
        // either way; it stays crisp.
        assert_eq!(game_view_scale((3440, 1440), true), (4, false));
        assert_eq!(game_view_scale((2560, 1080), true), (3, false));
        assert_eq!(game_view_scale((5120, 1440), true), (4, false));
        // An ultrawide Game tab that no whole scale fits: the next one up,
        // shrunk onto its height (1920x1080 into 1000 tall).
        assert_eq!(game_view_scale((3000, 1000), true), (3, true));
        assert_eq!(game_view_scale((3000, 1000), false), (2, false));
        // Smaller than the view: unchanged.
        assert_eq!(game_view_scale((300, 200), true), (1, false));
    }
}

#[cfg(test)]
mod key_route_tests {
    use super::{KeyRoute, KeyState, is_key_press, route_key};
    use reign_app::winit::keyboard::{KeyCode, PhysicalKey};

    const F11: PhysicalKey = PhysicalKey::Code(KeyCode::F11);
    const SPACE: PhysicalKey = PhysicalKey::Code(KeyCode::Space);
    const S: PhysicalKey = PhysicalKey::Code(KeyCode::KeyS);

    fn press(game_has_keyboard: bool) -> KeyState {
        KeyState { pressed: true, repeat: false, command: false, game_has_keyboard }
    }

    #[test]
    fn taken_keys_are_presses_and_what_egui_makes_of_them() {
        use egui::{Event, Key, Modifiers};
        let key = |pressed| Event::Key {
            key: Key::Delete,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        assert!(is_key_press(&key(true)));
        assert!(is_key_press(&Event::Text(" ".into())));
        assert!(!is_key_press(&key(false)), "releases still reach egui");
        assert!(!is_key_press(&Event::PointerGone));
    }

    #[test]
    fn f11_toggles_fullscreen_whoever_has_the_keyboard() {
        assert_eq!(route_key(F11, press(false)), KeyRoute::ToggleFullscreen);
        // Playing with the Game view focused: still the editor's, and the
        // game never sees it.
        assert_eq!(route_key(F11, press(true)), KeyRoute::ToggleFullscreen);
        let ctrl = KeyState { command: true, ..press(true) };
        assert_eq!(route_key(F11, ctrl), KeyRoute::ToggleFullscreen);
    }

    #[test]
    fn a_held_f11_does_not_flicker() {
        let held = KeyState { repeat: true, ..press(true) };
        assert_eq!(route_key(F11, held), KeyRoute::To { egui: false, game: false });
    }

    #[test]
    fn releases_reach_everyone() {
        for key in [F11, SPACE, S] {
            let up = KeyState { pressed: false, ..press(true) };
            assert_eq!(route_key(key, up), KeyRoute::To { egui: true, game: true });
        }
    }

    #[test]
    fn other_keys_go_where_the_keyboard_is() {
        assert_eq!(route_key(SPACE, press(true)), KeyRoute::To { egui: false, game: true });
        assert_eq!(route_key(SPACE, press(false)), KeyRoute::To { egui: true, game: false });
        // Ctrl+S saves, even while the game has the keyboard.
        let save = KeyState { command: true, ..press(true) };
        assert_eq!(route_key(S, save), KeyRoute::To { egui: true, game: false });
    }
}

#[cfg(test)]
mod fullscreen_sync_tests {
    use super::{FullscreenSync, fullscreen_sync};
    use std::time::Duration;

    const NOW: Duration = Duration::from_millis(0);
    const LATER: Duration = Duration::from_secs(3);

    #[test]
    fn changes_are_applied_once() {
        assert_eq!(fullscreen_sync(true, false, false, LATER), FullscreenSync::Apply(true));
        assert_eq!(fullscreen_sync(false, true, true, LATER), FullscreenSync::Apply(false));
        // Applied and in effect: nothing more to do, frame after frame.
        assert_eq!(fullscreen_sync(true, true, true, LATER), FullscreenSync::Nothing);
        assert_eq!(fullscreen_sync(false, false, false, LATER), FullscreenSync::Nothing);
    }

    #[test]
    fn a_window_made_fullscreen_by_the_user_is_left_alone() {
        // macOS's green button: not ours to undo.
        assert_eq!(fullscreen_sync(false, false, true, LATER), FullscreenSync::Nothing);
    }

    #[test]
    fn leaving_fullscreen_another_way_is_followed_not_fought() {
        assert_eq!(fullscreen_sync(true, true, false, LATER), FullscreenSync::UserLeft);
        // Just asked for: the window may not have switched yet.
        assert_eq!(fullscreen_sync(true, true, false, NOW), FullscreenSync::Nothing);
    }
}
