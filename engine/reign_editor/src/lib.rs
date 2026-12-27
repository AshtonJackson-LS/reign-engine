//! The Reign editor shell.
//!
//! [`run_editor`] opens a window with docked panels around a running
//! [`reign_app::App`]:
//!
//! - **Scene**: the scene through the editor's own camera, in every mode
//!   (apps implementing `draw_scene`; others show the game's frame):
//!   middle-drag or Space-drag pans, scroll zooms at the cursor, F frames
//!   the selection. Clicking selects the topmost object under the cursor
//!   and dragging moves it (snapped to pixels; Ctrl snaps to the 16-pixel
//!   grid), while playing too (Stop discards those edits). Keys over it are
//!   always the editor's.
//! - **Game**: the game's camera, in every mode (stopped: the scene as it
//!   would start). Both views are rendered offscreen, each only while its
//!   tab shows, at a whole-number scale where it fits, or filling the view
//!   with the toolbar's **Fill** (the next scale up, shrunk smoothly;
//!   pixels may be uneven). Its strip has the window shape (aspect),
//!   Scale, Maximize on Play and Stats. While playing, keyboard, mouse and
//!   pads reach the app while the Game view is hovered or focused
//!   (clicked), and an outline shows the mode. Play brings it to the
//!   front; Stop puts back the tab that was there.
//! - **Hierarchy**: the app's [`Scene`] as a tree: select, create,
//!   duplicate, delete, drag to reparent, toggle active. Right-click (or
//!   the toolbar's GameObject menu) creates an empty object or anything
//!   the app offers ([`EditorApp::create_items`]); Ctrl+Shift+N (or
//!   Ctrl+N) makes an empty object and Alt+Shift+N an empty child;
//!   Ctrl+I (or F2, or a double-click) renames the selection in place.
//!   The search box above the tree lists only the objects whose names
//!   match, as a flat list.
//! - **Inspector**: the selected object's name, transform and components,
//!   edited through reflection, with Add Component, Reset and Remove.
//! - **Console**: everything logged through `log`, with level filters.
//! - **Debug**: the app's own toggles, from [`EditorApp::debug_ui`].
//! - **Project**: the app's asset folder ([`EditorApp::assets`]): a folder
//!   tree and a thumbnail grid with search and a type filter; create,
//!   rename, move and delete assets and folders with their `.meta` files.
//!   Drag an asset onto a handle field in the Inspector, or a sprite into
//!   the Scene view to place it ([`EditorApp::create_from_asset`]). The
//!   Inspector shows a selected asset's import settings (Apply, Revert).
//!   Reloaded assets flash. Double-clicking a scene opens it; Create →
//!   Scene makes one in the folder shown. Files and folders dropped on the
//!   window from Explorer, Finder or a Linux file manager are copied into
//!   that folder.
//! - **Tilemap**: the Tilemap painter (brush, eraser, rectangle, flood
//!   fill, eyedropper; collision, marker and visual layers). Switching to
//!   it opens the selected object's tilemap, else the scene's first
//!   ([`EditorApp::tilemap_of`]), unless a map with unsaved edits is open.
//! - **Sprites**: the Sprite slicer (grid or by hand; names, pivots,
//!   density), saving a sprite sheet.
//! - **Animation**: the Animation editor (frame timeline, durations, loop
//!   mode, events, and a 120 Hz preview with play, pause, step and scrub).
//! - **Lighting**: a texture's normal map and light mask: create them from
//!   its colours, edit them by hand (wand, pencil, marquee, directions,
//!   brightness) and preview one point light on the sprite; saving links the
//!   maps from the sprite sheets that use the texture.
//! - A toolbar with Play, Pause, Step, Stop, the time scale, undo and redo,
//!   and the Scene menu (New Scene, Save, Open). Opening or making a scene
//!   while this one has unsaved changes asks whether to save them first.
//! - **Fullscreen** (the toolbar's button, or F11, even while the game has the
//!   keyboard): the editor window goes borderless fullscreen and the Game view
//!   fills it, with no toolbar or panels. F11 again returns to the editor. A
//!   hosted game can't change the window itself, so this is the editor's.
//!
//! Every scene edit can be undone (Ctrl+Z) and redone (Ctrl+Y or
//! Ctrl+Shift+Z); in an asset tool, the same keys undo the tool's own
//! edits while the pointer is over it; Ctrl+S saves the scene to its file, and an unsaved scene
//! is marked with `*` in the title.
//!
//! The editor starts in edit mode with the app loaded but not ticking.
//! Play snapshots the app ([`EditorApp::snapshot`]) and runs it; Stop puts
//! the snapshot back ([`EditorApp::restore`]), so edits made while playing
//! are discarded, as in Unity. Ticks keep their fixed length: time scale
//! changes how many run per frame.
//!
//! The editor knows nothing about any particular game; a game opts in by
//! implementing [`EditorApp`] for its [`reign_app::App`].
//!
//! Reign Hub opens a project's editor with the project folder as its first
//! argument. A game whose editor binary reads its own flags should read them
//! from [`game_args`], which leaves that folder out.

mod anim_editor;
mod assets_ui;
mod canvas_tab;
mod console;
mod create;
mod game_view;
mod gizmo;
mod handles3d;
mod hierarchy;
mod history;
mod hitboxes;
mod inspector;
mod layout;
mod lighting_editor;
mod lighting_modify;
mod material_editor;
mod material_preview;
mod particle_editor;
mod play;
mod prefab_ui;
mod rect_tool;
mod scene_view;
mod scenes;
mod shell;
mod slicer;
mod theme;
mod tilemap_painter;
mod undo;

use std::path::{Path, PathBuf};

pub use egui;
pub use reign_app::AppConfig;

pub use anim_editor::frame_rect;
pub use assets_ui::{AssetDrag, referrers};
pub use canvas_tab::{UiCanvas, UiDesignElement, UiFlowLink, UiFlowTarget};
pub use console::{CONSOLE_LINES, ConsoleBuffer, LogLine, init_logger};
pub use create::CreateRequest;
pub use handles3d::{HandleSpace, MOVE_SNAP, ROTATE_SNAP_DEGREES, SCALE_SNAP, Tool3D};
pub use history::{HISTORY_LIMIT, History};
pub use material_editor::new_material_path;
pub use material_preview::{PreviewSetup, PreviewShape};
pub use particle_editor::new_effect_path;
pub use play::{PlayControl, PlayMode, TIME_SCALES};
pub use rect_tool::UiRect;
pub use scene_view::{Orbit, SceneView, to_view};
pub use scenes::{SCENE_SUFFIX, new_scene_path};
pub use slicer::{fit as grid_fit, slice as slice_grid};
pub use undo::{Edits, TOOL_HISTORY};

use reign_app::{App, Ctx};
use reign_assets::{AssetChange, AssetDb, Guid, RgbaImage};
use reign_scene::{ComponentRegistry, ObjectId, Scene};

/// An app the editor can host.
///
/// The Hierarchy, Inspector and Scene-view gizmos work on the app's
/// [`Scene`] through reflection, so an app only says where its scene and
/// component registry are. Edits go straight into the scene; the app hears
/// about them through [`EditorApp::scene_edited`].
pub trait EditorApp: App {
    /// Everything Stop must put back: at least the simulation state,
    /// including the scene.
    type Snapshot: Clone;

    /// Taken when Play starts a run.
    fn snapshot(&self) -> Self::Snapshot;

    /// Puts a snapshot back when Stop ends the run.
    fn restore(&mut self, snapshot: Self::Snapshot);

    /// Applied at startup and around each editor frame, including while
    /// stopped. Keep background services such as audio in sync with Play.
    fn set_play_mode(&mut self, _mode: PlayMode) {}

    /// The scene the Hierarchy and Inspector show, if the app has one.
    fn scene(&self) -> Option<&Scene> {
        None
    }

    fn scene_mut(&mut self) -> Option<&mut Scene> {
        None
    }

    /// The component types Add Component offers.
    fn registry(&self) -> Option<&ComponentRegistry> {
        None
    }

    /// Whether the app can make a new component type from the editor. If so,
    /// Add Component ends with Create Component, which calls
    /// [`EditorApp::create_component`].
    fn can_create_component(&self) -> bool {
        false
    }

    /// Starts making a new component type, as Add Component → Create
    /// Component asks, with `name` (what was typed in the search box, maybe
    /// empty) as its suggested name: an app opens its own dialog.
    fn create_component(&mut self, _name: &str) {}

    /// Called every frame before the editor reads the scene: copy state
    /// that still lives outside the scene into it, so it shows up.
    fn sync_scene(&mut self) {}

    /// Called after the editor changed the scene (an edit, a move, undo):
    /// rebuild whatever the app derives from it.
    fn scene_edited(&mut self) {}

    /// Where Save writes the current scene, if it has a file.
    fn scene_path(&self) -> Option<PathBuf> {
        None
    }

    /// Scene files the Open menu offers.
    fn scene_files(&self) -> Vec<PathBuf> {
        Vec::new()
    }

    /// Replaces the current scene with the one in `path`.
    fn open_scene(&mut self, _path: &Path) -> Result<(), String> {
        Err("this app can't open scenes".into())
    }

    /// The contents of a new scene file (Scene → New Scene): an empty
    /// scene unless the app has a better start. `None` means this app
    /// can't make scenes.
    fn new_scene_text(&self) -> Option<String> {
        Scene::new().to_ron().ok()
    }

    /// The tilemap asset `object` draws, if any. The Tilemap tab opens the
    /// selected object's, or else the first one in the scene.
    fn tilemap_of(&self, _object: ObjectId) -> Option<Guid> {
        None
    }

    /// The world pixel at the top-left of the last frame drawn (the
    /// camera), for clicking and gizmos in the Scene view of an app without
    /// `draw_scene`.
    fn view_origin(&self) -> Option<(f32, f32)> {
        None
    }

    /// How much the game's camera zoomed the last frame drawn (1 is 100%),
    /// for clicking in the Scene view.
    fn view_zoom(&self) -> f32 {
        1.0
    }

    /// The game's window size in pixels (Project Settings), for the Game
    /// tab's aspect menu. `None` leaves that choice out.
    fn game_window_size(&self) -> Option<(u32, u32)> {
        None
    }

    /// Draws `material` for the Material tab's preview into `renderer`'s
    /// frame, on `setup`'s shape and light, exactly as the game draws a
    /// mesh, and presents it. False if the app can't; the tab then shows its
    /// CPU approximation.
    fn draw_material_preview(
        &mut self,
        _renderer: &mut reign_render::Renderer,
        _material: &reign_assets::Material,
        _setup: &PreviewSetup,
    ) -> bool {
        false
    }

    /// Draws and presents a stopped scene through the editor's independent
    /// camera. Return false to use the normal game frame instead.
    fn draw_scene(&mut self, _renderer: &mut reign_render::Renderer, _view: SceneView) -> bool {
        false
    }

    /// Where `object` is in 3D, as a sphere (centre and radius) round what
    /// it draws, or `None` if it isn't a 3D object: for clicking it and
    /// focusing on it in the Scene view's 3D mode.
    fn object_3d(&self, _object: ObjectId) -> Option<([f32; 3], f32)> {
        None
    }

    /// Moves `object` by `offset` in world units from where it was when the
    /// drag began (`begin` is true on its first call): the 3D move handles.
    /// Returns whether it moved.
    fn move_3d(&mut self, _object: ObjectId, _begin: bool, _offset: [f32; 3]) -> bool {
        false
    }

    /// Turns `object` by `radians` about the world `axis` from how it was
    /// when the drag began (`begin` is true on its first call): the 3D
    /// rotate handles. Returns whether it turned.
    fn rotate_3d(
        &mut self,
        _object: ObjectId,
        _begin: bool,
        _axis: [f32; 3],
        _radians: f32,
    ) -> bool {
        false
    }

    /// Multiplies `object`'s scale along its own x, y and z by `factors`
    /// from what it was when the drag began (`begin` is true on its first
    /// call): the 3D scale handles. Scale is always local, as in Unity.
    /// Returns whether it changed.
    fn scale_3d(&mut self, _object: ObjectId, _begin: bool, _factors: [f32; 3]) -> bool {
        false
    }

    /// The eight corners of the box round what `object` draws, in world
    /// space (corner `i` takes the max along axis `k` when bit `k` of `i`
    /// is set): the Scene view outlines the selection with it. `None`
    /// draws no outline.
    fn box_3d(&self, _object: ObjectId) -> Option<[[f32; 3]; 8]> {
        None
    }

    /// `object`'s own x, y and z axes in world space (any length): what the
    /// Local handles and the scale handles follow. `None` uses the world's.
    fn axes_3d(&self, _object: ObjectId) -> Option<[[f32; 3]; 3]> {
        None
    }

    /// The object a click in the 3D Scene view hits: the nearest whose mesh
    /// the ray from `origin` along `dir` (length 1, world space) crosses.
    /// `Some(None)` is a click on nothing; `None` (the default) means the
    /// app doesn't pick by mesh, and the view picks by
    /// [`EditorApp::object_3d`]'s spheres instead.
    fn pick_3d(&mut self, _origin: [f32; 3], _dir: [f32; 3]) -> Option<Option<ObjectId>> {
        None
    }

    /// The topmost UI element (a game's Canvas UI) at world pixel `at` in
    /// the 2D Scene view, if any: clicks there select it before anything
    /// under it.
    fn ui_pick(&self, _at: (f32, f32)) -> Option<ObjectId> {
        None
    }

    /// Where a UI element is in the 2D Scene view, for its rect handles:
    /// `None` if `object` isn't one.
    fn ui_rect(&self, _object: ObjectId) -> Option<UiRect> {
        None
    }

    /// Moves or resizes a UI element to fill `rect` (x, y, w, h in world
    /// pixels), keeping its anchors. Returns whether it changed.
    fn set_ui_rect(&mut self, _object: ObjectId, _rect: [f32; 4]) -> bool {
        false
    }

    /// Sets a UI element's anchors (fractions of its parent), keeping it
    /// where it is. Returns whether they changed.
    fn set_ui_anchors(&mut self, _object: ObjectId, _min: [f32; 2], _max: [f32; 2]) -> bool {
        false
    }

    /// The canvases the Canvas tab can show. None (the default) leaves
    /// the tab empty.
    fn ui_canvases(&self) -> Vec<UiCanvas> {
        Vec::new()
    }

    /// The top-level canvas `object` is on (or is), if it's UI.
    fn ui_canvas_of(&self, _object: ObjectId) -> Option<ObjectId> {
        None
    }

    /// A canvas's screens, in order, and its start screen.
    fn ui_screens(&self, _canvas: ObjectId) -> (Vec<ObjectId>, Option<ObjectId>) {
        (Vec::new(), None)
    }

    /// The canvas laid out on a screen `screen` pixels big, `showing` the
    /// one of its screens shown: each element's place in those pixels,
    /// the canvas first.
    fn ui_design(
        &self,
        _canvas: ObjectId,
        _screen: (u32, u32),
        _showing: Option<ObjectId>,
    ) -> Vec<UiDesignElement> {
        Vec::new()
    }

    /// Draws the canvas as [`EditorApp::ui_design`] lays it out, over the
    /// whole of `renderer`'s frame, and presents it. Return false if the
    /// app can't.
    fn draw_ui_design(
        &mut self,
        _renderer: &mut reign_render::Renderer,
        _canvas: ObjectId,
        _showing: Option<ObjectId>,
    ) -> bool {
        false
    }

    /// Moves or resizes an element of the design view to `rect` (pixels of
    /// a `screen`-sized screen), keeping its anchors.
    fn set_ui_design_rect(
        &mut self,
        _canvas: ObjectId,
        _screen: (u32, u32),
        _showing: Option<ObjectId>,
        _object: ObjectId,
        _rect: [f32; 4],
    ) -> bool {
        false
    }

    /// Sets an element's anchors from the design view, keeping it in
    /// place.
    fn set_ui_design_anchors(
        &mut self,
        _canvas: ObjectId,
        _screen: (u32, u32),
        _showing: Option<ObjectId>,
        _object: ObjectId,
        _anchors: ([f32; 2], [f32; 2]),
    ) -> bool {
        false
    }

    /// Every button on a canvas and where it leads.
    fn ui_flow(&self, _canvas: ObjectId) -> Vec<UiFlowLink> {
        Vec::new()
    }

    /// Sets where a button leads. Returns whether it changed.
    fn set_ui_flow(&mut self, _button: ObjectId, _target: UiFlowTarget) -> bool {
        false
    }

    /// Makes a screen its canvas's start screen.
    fn set_ui_start_screen(&mut self, _screen: ObjectId) -> bool {
        false
    }

    /// The app's own controls in the Scene view's strip, after Focus and
    /// Reset view, while the scene is stopped: a Gizmos menu, say.
    fn scene_view_ui(&mut self, _ui: &mut egui::Ui) {}

    /// The app's own toolbar menus and status, drawn after the GameObject
    /// menu every frame. It may also open windows through `ui.ctx()`.
    fn toolbar_ui(&mut self, _ui: &mut egui::Ui) -> EditorRequests {
        EditorRequests::default()
    }

    /// Every key pressed and pad input since the last frame, whoever had
    /// the input (the editor's panels, the Game view, or nobody), heard
    /// before the frame's UI: for a "press the key to bind" listener.
    /// Called every frame, often with nothing. Returning true takes the
    /// keys: the editor's panels and shortcuts don't see this frame's key
    /// presses, so binding Delete doesn't also delete the selection.
    fn input_heard(&mut self, _heard: &[Heard]) -> bool {
        false
    }

    /// The app's own debug toggles and actions, shown in the Debug panel.
    fn debug_ui(&mut self, _ctx: &mut Ctx, _ui: &mut egui::Ui) {}

    /// The app's asset database, for the Project panel, the asset tools
    /// and hot reload. It lives as long as the program (a game keeps it in
    /// a static), so panels can hold it beside the app's scene.
    fn assets(&self) -> Option<&'static AssetDb> {
        None
    }

    /// Assets that changed on disk, or that an editor tool saved, were
    /// reloaded (at a frame boundary, before any ticks): refresh whatever
    /// was built from them.
    fn assets_changed(&mut self, _ctx: &mut Ctx, _changes: &[AssetChange]) {}

    /// What the Create menus (GameObject menu, Hierarchy right-click) offer
    /// besides an empty object, as menu paths such as
    /// `"2D Object/Sprites/Square"`.
    fn create_items(&self) -> Vec<String> {
        Vec::new()
    }

    /// Makes the object a [`EditorApp::create_items`] path names, under
    /// `parent` (or at the top level), with its world position at pixel
    /// `at` (the middle of the view).
    fn create(
        &mut self,
        _item: &str,
        _parent: Option<ObjectId>,
        _at: (i32, i32),
    ) -> Option<ObjectId> {
        None
    }

    /// An asset was dropped into the Scene view at world pixel `at`: make
    /// an object for it in the scene, if this kind of asset makes one.
    /// `sprite` names the sprite when one sprite of a sheet was dragged.
    fn create_from_asset(
        &mut self,
        _asset: Guid,
        _sprite: Option<&str>,
        _at: (i32, i32),
    ) -> Option<ObjectId> {
        None
    }

    /// A new icon for the editor's window, when the app has one to give (a
    /// setting that changed it). Asked once a frame; the editor shows it and
    /// forgets it, so give each icon once. macOS has no window icon.
    fn take_window_icon(&mut self) -> Option<RgbaImage> {
        None
    }

    /// A new title for the editor's window (the scene's file name is added
    /// after it), when the app has one to give: a project renamed in its
    /// settings. Asked once a frame, like [`EditorApp::take_window_icon`].
    fn take_window_title(&mut self) -> Option<String> {
        None
    }

    /// The collision layers' names, by number (index 0 is layer 0), for
    /// fields marked `#[reflect(layer)]` or `#[reflect(layer_mask)]`. An
    /// empty name, or a layer past the end, is shown by its number.
    fn layer_names(&self) -> Vec<String> {
        Vec::new()
    }

    /// The project's tags, in the order the Inspector's tag menu shows
    /// them.
    fn tag_names(&self) -> Vec<String> {
        Vec::new()
    }

    /// Adds a tag to the project's list, from the Inspector. An error says
    /// why it couldn't (shown in the Console).
    fn add_tag(&mut self, _tag: &str) -> Result<(), String> {
        Err("this editor keeps no list of tags".into())
    }
}

/// A press from a keyboard or a pad, for [`EditorApp::input_heard`].
/// Mouse buttons aren't here: a listener knows best which clicks are
/// meant for its own buttons, so it reads them from egui.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Heard {
    /// A key went down (repeats left out), by its place on the keyboard.
    Key(reign_app::winit::keyboard::KeyCode),
    Pad(reign_app::PadInput),
}

/// What an app asked the editor to do from [`EditorApp::toolbar_ui`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EditorRequests {
    /// Save the open scene, as Ctrl+S does.
    pub save_scene: bool,
    /// Close the editor at the end of this frame.
    pub quit: bool,
    /// End the run, as Stop does: the game quit (a UI button's Quit).
    pub stop_play: bool,
}

/// How the editor starts.
#[derive(Clone, Debug)]
pub struct EditorConfig {
    /// The window. Its `exit_after` ends the editor too, for smoke tests.
    pub app: AppConfig,
    /// Start a run (as if Play were pressed) instead of edit mode.
    pub start_playing: bool,
}

/// More about how the editor starts, for measuring it: see
/// [`run_editor_with`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StartOptions {
    /// Start with the Game view over the whole screen, as F11 does.
    pub game_fullscreen: bool,
    /// Don't wait for the display between frames.
    pub no_vsync: bool,
}

impl Default for EditorConfig {
    fn default() -> Self {
        EditorConfig {
            app: AppConfig {
                title: "Reign Editor".into(),
                size: (1600, 900),
                min_size: (960, 540),
                ..AppConfig::default()
            },
            start_playing: false,
        }
    }
}

/// Opens the editor around the app `make` builds, once the window and
/// renderer exist. Call [`init_logger`] first to fill the Console.
pub fn run_editor<A, F>(config: EditorConfig, make: F)
where
    A: EditorApp,
    F: FnOnce(&mut Ctx) -> A,
{
    run_editor_with(config, StartOptions::default(), make);
}

/// [`run_editor`] with more [`StartOptions`]. They're not in
/// [`EditorConfig`] because games with their own editor write that out field
/// by field: another field there stops them compiling.
pub fn run_editor_with<A, F>(config: EditorConfig, options: StartOptions, make: F)
where
    A: EditorApp,
    F: FnOnce(&mut Ctx) -> A,
{
    shell::run(config, options, make);
}

/// The process's arguments for a game's own flags: everything after the
/// program name, without the project folder Reign Hub passes first (see
/// [`split_project_arg`]). Read a game editor's flags from this, not
/// `std::env::args`, or opening the project from the hub fails on an
/// argument the game doesn't know.
pub fn game_args() -> Vec<String> {
    split_project_arg(std::env::args().skip(1)).1
}

/// Splits a leading project folder off `args` (the program name already
/// left out): the first argument, when it isn't a flag and names a folder
/// that exists. Reign Hub opens an editor as `editor <project folder>`, and
/// `cargo run --bin <crate>-editor -- . --check` does the same by hand.
pub fn split_project_arg(args: impl IntoIterator<Item = String>) -> (Option<PathBuf>, Vec<String>) {
    let mut args: Vec<String> = args.into_iter().collect();
    let project = args
        .first()
        .filter(|a| !a.starts_with('-') && Path::new(a.as_str()).is_dir())
        .map(PathBuf::from);
    if project.is_some() {
        args.remove(0);
    }
    (project, args)
}

#[cfg(test)]
mod project_arg_tests {
    use super::split_project_arg;

    fn split(args: &[&str]) -> (Option<std::path::PathBuf>, Vec<String>) {
        split_project_arg(args.iter().map(|a| a.to_string()))
    }

    #[test]
    fn a_leading_folder_is_the_project() {
        let dir = std::env::temp_dir();
        let dir_text = dir.to_string_lossy().into_owned();
        let (project, rest) = split(&[&dir_text, "--play", "--seed", "4"]);
        assert_eq!(project, Some(dir));
        assert_eq!(rest, ["--play", "--seed", "4"]);
    }

    #[test]
    fn flags_alone_are_left_alone() {
        assert_eq!(
            split(&["--play", "--seed", "4"]),
            (None, vec!["--play".into(), "--seed".into(), "4".into()])
        );
        assert_eq!(split(&[]), (None, vec![]));
    }

    #[test]
    fn only_a_leading_folder_counts() {
        // A folder later on is some flag's value, like --export-scene DIR.
        let dir = std::env::temp_dir().to_string_lossy().into_owned();
        let (project, rest) = split(&["--export-scene", &dir]);
        assert_eq!(project, None);
        assert_eq!(rest.len(), 2);
    }

    #[test]
    fn a_missing_folder_is_not_a_project() {
        let (project, rest) = split(&["no/such/folder/here", "--play"]);
        assert_eq!(project, None);
        assert_eq!(rest, ["no/such/folder/here", "--play"]);
    }
}
