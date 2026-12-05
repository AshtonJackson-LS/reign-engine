//! The editor's tabs and where they go: one table of every tab, the
//! default layout built from it, reopening a closed tab in a sensible
//! place, and the layout saved per project in `.reign/editor-layout.ron`.
//!
//! Adding a tab takes a [`Tab`] variant and a row in [`TABS`]; the Window
//! menu, the default layout and the saved file all read the table.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use egui_dock::{DockState, NodeIndex, NodePath, TabPath};
use serde::{Deserialize, Serialize};

/// A docked panel. Saved by its [`TabInfo::title`], so renaming a title
/// drops that tab from layouts saved before (it comes back closed).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Tab {
    Scene,
    Game,
    Hierarchy,
    Inspector,
    Debug,
    Console,
    Project,
    Tilemap,
    Sprites,
    Animation,
    Particles,
    Lighting,
    Material,
    /// Game UI: a canvas's design and the flow between its screens.
    Canvas,
}

/// Where a tab goes when it opens: next to the open tabs with the same
/// spot, or, with none open, in a new group on that side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Spot {
    /// With the Scene and Game views.
    Center,
    /// A full-height column on the left.
    Left,
    /// A full-height column on the right.
    Right,
    /// Under the Scene and Game views.
    Bottom,
}

/// One row of [`TABS`].
pub(crate) struct TabInfo {
    pub tab: Tab,
    /// The tab's title, its name in the Window menu and in the saved
    /// layout.
    pub title: &'static str,
    pub spot: Spot,
    /// Whether the tab has a close button. A tab that can't close is
    /// always open.
    pub closable: bool,
    /// Open in the default layout.
    pub open_by_default: bool,
}

/// Every tab, in the Window menu's order. Within a spot, the default
/// layout opens them in this order too.
pub(crate) const TABS: &[TabInfo] = &[
    info(Tab::Scene, "Scene", Spot::Center, false, true),
    info(Tab::Game, "Game", Spot::Center, false, true),
    info(Tab::Hierarchy, "Hierarchy", Spot::Left, true, true),
    info(Tab::Inspector, "Inspector", Spot::Right, true, true),
    info(Tab::Project, "Project", Spot::Bottom, true, true),
    info(Tab::Console, "Console", Spot::Bottom, true, true),
    info(Tab::Debug, "Debug", Spot::Right, true, false),
    info(Tab::Tilemap, "Tilemap", Spot::Center, true, false),
    info(Tab::Sprites, "Sprites", Spot::Center, true, false),
    info(Tab::Animation, "Animation", Spot::Center, true, false),
    info(Tab::Particles, "Particles", Spot::Center, true, false),
    info(Tab::Lighting, "Lighting", Spot::Center, true, false),
    info(Tab::Material, "Material", Spot::Center, true, false),
    info(Tab::Canvas, "Canvas", Spot::Center, true, false),
];

const fn info(tab: Tab, title: &'static str, spot: Spot, closable: bool, open: bool) -> TabInfo {
    TabInfo { tab, title, spot, closable, open_by_default: open }
}

impl Tab {
    pub(crate) fn info(self) -> &'static TabInfo {
        TABS.iter()
            .find(|row| row.tab == self)
            .unwrap_or_else(|| panic!("{self:?} needs a row in layout::TABS"))
    }

    fn from_title(title: &str) -> Option<Tab> {
        TABS.iter().find(|row| row.title == title).map(|row| row.tab)
    }

    /// The asset tools, which keep their own undo history.
    pub(crate) fn is_tool(self) -> bool {
        matches!(
            self,
            Tab::Tilemap
                | Tab::Sprites
                | Tab::Animation
                | Tab::Particles
                | Tab::Lighting
                | Tab::Material
        )
    }
}

/// How much of the window the side columns and the bottom group take.
const LEFT: f32 = 0.18;
const RIGHT: f32 = 0.78;
const BOTTOM: f32 = 0.70;

/// Scene and Game as tabs in the centre (Scene in front), Hierarchy
/// left, Inspector right, Project and Console under them; everything else
/// closed.
pub(crate) fn default_layout() -> DockState<Tab> {
    let open = |spot| -> Vec<Tab> {
        TABS.iter().filter(|r| r.open_by_default && r.spot == spot).map(|r| r.tab).collect()
    };
    let mut dock = DockState::new(open(Spot::Center));
    let surface = dock.main_surface_mut();
    let mut center = NodeIndex::root();
    let left = open(Spot::Left);
    if !left.is_empty() {
        [center, _] = surface.split_left(center, LEFT, left);
    }
    let right = open(Spot::Right);
    if !right.is_empty() {
        [center, _] = surface.split_right(center, RIGHT, right);
    }
    let bottom = open(Spot::Bottom);
    if !bottom.is_empty() {
        surface.split_below(center, BOTTOM, bottom);
    }
    dock
}

/// Shows `tab`: focuses it if it's open, else opens it with the open tabs
/// of its spot (centre tabs with the Scene view, else the Game view), or in
/// a new group on its side.
pub(crate) fn open_tab(dock: &mut DockState<Tab>, tab: Tab) {
    if let Some(found) = dock.find_tab(&tab) {
        focus(dock, found);
        return;
    }
    let spot = tab.info().spot;
    let game = main_view(dock);
    let beside = if spot == Spot::Center {
        game
    } else {
        dock.iter_all_tabs().find(|(_, t)| t.info().spot == spot).map(|(path, _)| path)
    };
    let found = if let Some(beside) = beside {
        let node = NodePath { surface: beside.surface, node: beside.node };
        let Ok(leaf) = dock.leaf_mut(node) else { return };
        leaf.append_tab(tab);
        let index = leaf.len() - 1;
        TabPath::new(node.surface, node.node, index.into())
    } else if let Some(game) = game {
        let tree = &mut dock[game.surface];
        let [_, new] = match spot {
            Spot::Left => tree.split_left(NodeIndex::root(), LEFT, vec![tab]),
            Spot::Right => tree.split_right(NodeIndex::root(), RIGHT, vec![tab]),
            Spot::Bottom | Spot::Center => tree.split_below(game.node, BOTTOM, vec![tab]),
        };
        TabPath::new(game.surface, new, 0.into())
    } else {
        dock.main_surface_mut().push_to_first_leaf(tab);
        match dock.find_tab(&tab) {
            Some(found) => found,
            None => return,
        }
    };
    focus(dock, found);
}

/// Where the Scene view is, else the Game view: the centre group.
fn main_view(dock: &DockState<Tab>) -> Option<TabPath> {
    dock.find_tab(&Tab::Scene).or_else(|| dock.find_tab(&Tab::Game))
}

/// What Play put behind the Game view, for Stop to bring back: the tab in
/// front of the Game view's group and the focused tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Front {
    group: Option<Tab>,
    focused: Option<Tab>,
}

/// Brings the Game view to the front and focuses it (Play), returning what
/// was in front before.
pub(crate) fn show_game(dock: &mut DockState<Tab>) -> Front {
    let group = dock.find_tab(&Tab::Game).and_then(|path| {
        let leaf = dock.leaf(path.node_path()).ok()?;
        leaf.tabs().get(leaf.active.0).copied()
    });
    let focused = dock.find_active_focused().map(|(_, tab)| *tab);
    open_tab(dock, Tab::Game);
    Front { group, focused }
}

/// Puts back what [`show_game`] hid (Stop), as far as those tabs are still
/// open.
pub(crate) fn restore_front(dock: &mut DockState<Tab>, front: Front) {
    if let Some(path) = front.group.and_then(|tab| dock.find_tab(&tab)) {
        let _ = dock.set_active_tab(path);
    }
    if let Some(path) = front.focused.and_then(|tab| dock.find_tab(&tab)) {
        focus(dock, path);
    }
}

fn focus(dock: &mut DockState<Tab>, path: TabPath) {
    let _ = dock.set_active_tab(path);
    dock.set_focused_node_and_surface(NodePath { surface: path.surface, node: path.node });
}

/// Where a project keeps its editor layout. `.reign/` holds a `.gitignore`
/// of its own, so the folder stays out of the project's repository.
pub(crate) fn layout_file(project: &Path) -> PathBuf {
    project.join(".reign").join("editor-layout.ron")
}

/// Bump when the saved shape changes; other versions load as the default.
const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct Saved {
    version: u32,
    dock: DockState<String>,
}

/// The layout as the file's text.
pub(crate) fn to_text(dock: &DockState<Tab>) -> String {
    let saved = Saved { version: VERSION, dock: dock.map_tabs(|t| t.info().title.to_owned()) };
    ron::ser::to_string_pretty(&saved, ron::ser::PrettyConfig::default()).unwrap_or_default()
}

/// Reads a saved layout. `None` (use the default) for text that doesn't
/// parse, another version, or a layout with neither the Scene nor the Game
/// view. Unknown tabs and repeats are dropped. A layout from before the
/// Scene view had a tab of its own gets one just before the Game view.
pub(crate) fn from_text(text: &str) -> Option<DockState<Tab>> {
    let saved: Saved = ron::from_str(text).ok()?;
    if saved.version != VERSION {
        return None;
    }
    let mut seen = BTreeSet::new();
    let dock = saved.dock.filter_map_tabs(|title| {
        let tab = Tab::from_title(title)?;
        seen.insert(tab.info().title).then_some(tab)
    });
    main_view(&dock)?;
    let mut dock = dock;
    // Saved before Scene and Game were apart: Scene goes in front of Game.
    if dock.find_tab(&Tab::Scene).is_none()
        && let Some(game) = dock.find_tab(&Tab::Game)
        && let Ok(leaf) = dock.leaf_mut(game.node_path())
    {
        let active = leaf.active.0;
        leaf.insert_tab(game.tab, Tab::Scene);
        // The group keeps the tab it had in front; where that was Game,
        // which showed the scene while not playing, Scene takes its place.
        if active != game.tab.0 {
            leaf.active = (if active > game.tab.0 { active + 1 } else { active }).into();
        }
    }
    // A tab that can't close must be there; one the file lost comes back.
    for row in TABS.iter().filter(|r| !r.closable) {
        if dock.find_tab(&row.tab).is_none() {
            open_tab(&mut dock, row.tab);
        }
    }
    Some(dock)
}

/// The project's saved layout, or the default when there is none or it
/// can't be read.
pub(crate) fn load(file: Option<&Path>) -> DockState<Tab> {
    let Some(file) = file else { return default_layout() };
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return default_layout(),
        Err(e) => {
            log::warn!("can't read the editor layout {}: {e}", file.display());
            return default_layout();
        }
    };
    from_text(&text).unwrap_or_else(|| {
        log::warn!("the editor layout {} is out of date; using the default", file.display());
        default_layout()
    })
}

/// Writes `text` to `file`, with the folder's `.gitignore`.
pub(crate) fn save(file: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
        let ignore = dir.join(".gitignore");
        if !ignore.exists() {
            std::fs::write(ignore, "# The editor's own files for this project.\n*\n")?;
        }
    }
    std::fs::write(file, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(dock: &DockState<Tab>) -> Vec<Tab> {
        dock.iter_all_tabs().map(|(_, t)| *t).collect()
    }

    /// The tab sharing a group with `tab`.
    fn group(dock: &DockState<Tab>, tab: Tab) -> Vec<Tab> {
        let path = dock.find_tab(&tab).expect("open");
        let node = NodePath { surface: path.surface, node: path.node };
        dock.leaf(node).expect("a leaf").tabs().to_vec()
    }

    /// The tab in front of `tab`'s group.
    fn front(dock: &DockState<Tab>, tab: Tab) -> Tab {
        let path = dock.find_tab(&tab).expect("open");
        let leaf = dock.leaf(path.node_path()).expect("a leaf");
        leaf.tabs()[leaf.active.0]
    }

    #[test]
    fn every_tab_has_one_row() {
        let titles: BTreeSet<_> = TABS.iter().map(|r| r.title).collect();
        assert_eq!(titles.len(), TABS.len(), "titles are unique");
        let tabs: std::collections::HashSet<_> = TABS.iter().map(|r| r.tab).collect();
        assert_eq!(tabs.len(), TABS.len(), "each tab once");
        assert!(TABS.iter().filter(|r| !r.closable).all(|r| r.open_by_default));
    }

    #[test]
    fn default_layout_is_lean() {
        let dock = default_layout();
        let mut tabs = open(&dock);
        tabs.sort_by_key(|t| t.info().title);
        assert_eq!(
            tabs,
            [Tab::Console, Tab::Game, Tab::Hierarchy, Tab::Inspector, Tab::Project, Tab::Scene]
        );
        // Scene and Game share the centre, Scene in front.
        assert_eq!(group(&dock, Tab::Game), [Tab::Scene, Tab::Game]);
        assert_eq!(front(&dock, Tab::Game), Tab::Scene);
        assert_eq!(group(&dock, Tab::Project), [Tab::Project, Tab::Console]);
        assert!(!Tab::Scene.info().closable && !Tab::Game.info().closable);
    }

    #[test]
    fn the_canvas_tab_is_closed_until_opened_beside_the_views() {
        let row = Tab::Canvas.info();
        assert_eq!(
            (row.title, row.spot, row.closable, row.open_by_default),
            ("Canvas", Spot::Center, true, false)
        );
        assert!(!Tab::Canvas.is_tool(), "its edits are scene edits, in the scene's history");
        let mut dock = default_layout();
        assert!(dock.find_tab(&Tab::Canvas).is_none());
        open_tab(&mut dock, Tab::Canvas);
        let canvas = dock.find_tab(&Tab::Canvas).expect("opened");
        let scene = dock.find_tab(&Tab::Scene).expect("scene");
        assert_eq!(
            (canvas.surface, canvas.node),
            (scene.surface, scene.node),
            "in the centre group"
        );
        // Saved and read back, it stays open.
        let back = from_text(&to_text(&dock)).expect("reads");
        assert!(back.find_tab(&Tab::Canvas).is_some());
    }

    #[test]
    fn layout_round_trips() {
        let mut dock = default_layout();
        open_tab(&mut dock, Tab::Material);
        open_tab(&mut dock, Tab::Debug);
        let text = to_text(&dock);
        let back = from_text(&text).expect("loads");
        assert_eq!(open(&back), open(&dock));
        assert_eq!(group(&back, Tab::Game), [Tab::Scene, Tab::Game, Tab::Material]);
        assert_eq!(group(&back, Tab::Inspector), [Tab::Inspector, Tab::Debug]);
        assert_eq!(to_text(&back), text);
    }

    #[test]
    fn bad_files_mean_the_default() {
        assert!(from_text("").is_none());
        assert!(from_text("not ron at all {").is_none());
        let other_version = to_text(&default_layout()).replacen("version: 1", "version: 99", 1);
        assert!(from_text(&other_version).is_none());
        // Neither view: reset.
        let no_views = to_text(&default_layout())
            .replace("\"Game\"", "\"Gone\"")
            .replace("\"Scene\"", "\"Gone\"");
        assert!(from_text(&no_views).is_none());
        // One of them lost: it comes back beside the other.
        let no_game = to_text(&default_layout()).replace("\"Game\"", "\"Gone\"");
        let back = from_text(&no_game).expect("loads");
        assert_eq!(group(&back, Tab::Scene), [Tab::Scene, Tab::Game]);

        let dir = std::env::temp_dir().join(format!("reign-layout-{}", std::process::id()));
        let file = layout_file(&dir);
        assert_eq!(open(&load(Some(&file))), open(&default_layout()), "missing file");
        save(&file, "garbage").unwrap();
        assert_eq!(open(&load(Some(&file))), open(&default_layout()), "unreadable file");
        assert!(dir.join(".reign/.gitignore").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_and_repeated_tabs_are_dropped() {
        let mut dock = default_layout();
        open_tab(&mut dock, Tab::Sprites);
        let text = to_text(&dock)
            .replace("\"Sprites\"", "\"Retired\"")
            .replace("\"Console\"", "\"Project\"");
        let back = from_text(&text).expect("loads");
        assert!(back.find_tab(&Tab::Sprites).is_none());
        assert!(back.find_tab(&Tab::Console).is_none());
        assert_eq!(open(&back).iter().filter(|t| **t == Tab::Project).count(), 1);
    }

    #[test]
    fn reopened_tabs_go_to_their_spot() {
        let mut dock = default_layout();
        // A tool joins the Game view's group and is focused.
        open_tab(&mut dock, Tab::Tilemap);
        assert_eq!(group(&dock, Tab::Game), [Tab::Scene, Tab::Game, Tab::Tilemap]);
        let path = dock.find_tab(&Tab::Tilemap).unwrap();
        let leaf = dock.leaf(NodePath { surface: path.surface, node: path.node }).unwrap();
        assert_eq!(leaf.active, path.tab);
        // Debug joins the Inspector.
        open_tab(&mut dock, Tab::Debug);
        assert_eq!(group(&dock, Tab::Inspector), [Tab::Inspector, Tab::Debug]);

        // Closed groups come back as a group on their side.
        for tab in [Tab::Hierarchy, Tab::Project, Tab::Console, Tab::Inspector, Tab::Debug] {
            let path = dock.find_tab(&tab).unwrap();
            dock.remove_tab(path);
        }
        open_tab(&mut dock, Tab::Hierarchy);
        open_tab(&mut dock, Tab::Console);
        open_tab(&mut dock, Tab::Project);
        open_tab(&mut dock, Tab::Inspector);
        assert_eq!(group(&dock, Tab::Hierarchy), [Tab::Hierarchy]);
        assert_eq!(group(&dock, Tab::Console), [Tab::Console, Tab::Project]);
        assert_eq!(group(&dock, Tab::Inspector), [Tab::Inspector]);
        assert_eq!(group(&dock, Tab::Game), [Tab::Scene, Tab::Game, Tab::Tilemap]);
        // Opening an open tab only focuses it.
        open_tab(&mut dock, Tab::Game);
        assert_eq!(open(&dock).len(), 7);
    }

    /// A layout saved before Scene had a tab of its own: the centre group
    /// held Game (shown as "Scene" while not playing) and maybe tools.
    fn phase_one_layout(front_tab: &str) -> String {
        let mut dock = default_layout();
        open_tab(&mut dock, Tab::Material);
        let scene = dock.find_tab(&Tab::Scene).unwrap();
        dock.remove_tab(scene);
        assert!(!to_text(&dock).contains("\"Scene\""));
        let tab = Tab::from_title(front_tab).unwrap();
        let path = dock.find_tab(&tab).unwrap();
        dock.set_active_tab(path).unwrap();
        to_text(&dock)
    }

    #[test]
    fn old_layouts_get_a_scene_tab_beside_game() {
        // Game was in front: Scene, which it used to show, is now.
        let back = from_text(&phase_one_layout("Game")).expect("not reset");
        assert_eq!(group(&back, Tab::Game), [Tab::Scene, Tab::Game, Tab::Material]);
        assert_eq!(front(&back, Tab::Game), Tab::Scene);
        // A tool was in front: it stays there.
        let back = from_text(&phase_one_layout("Material")).expect("not reset");
        assert_eq!(group(&back, Tab::Game), [Tab::Scene, Tab::Game, Tab::Material]);
        assert_eq!(front(&back, Tab::Game), Tab::Material);
        // The rest of the layout is kept.
        assert_eq!(group(&back, Tab::Project), [Tab::Project, Tab::Console]);
    }

    #[test]
    fn views_apart_keep_tools_with_scene() {
        // Game dragged out to sit beside Scene.
        let mut dock = default_layout();
        let game = dock.find_tab(&Tab::Game).unwrap();
        let removed = dock.remove_tab(game).unwrap();
        let scene = dock.find_tab(&Tab::Scene).unwrap();
        dock[scene.surface].split_right(scene.node, 0.5, vec![removed]);
        open_tab(&mut dock, Tab::Lighting);
        assert_eq!(group(&dock, Tab::Scene), [Tab::Scene, Tab::Lighting]);
        assert_eq!(group(&dock, Tab::Game), [Tab::Game]);
        let back = from_text(&to_text(&dock)).expect("loads");
        assert_eq!(group(&back, Tab::Game), [Tab::Game]);
    }

    #[test]
    fn play_shows_game_and_stop_puts_back_the_front() {
        let mut dock = default_layout();
        // Scene in front and focused.
        open_tab(&mut dock, Tab::Scene);
        let saved = show_game(&mut dock);
        assert_eq!(front(&dock, Tab::Game), Tab::Game);
        assert_eq!(dock.find_active_focused().map(|(_, t)| *t), Some(Tab::Game));
        restore_front(&mut dock, saved);
        assert_eq!(front(&dock, Tab::Game), Tab::Scene);
        assert_eq!(dock.find_active_focused().map(|(_, t)| *t), Some(Tab::Scene));

        // The Inspector focused, Scene in front of the centre.
        open_tab(&mut dock, Tab::Inspector);
        let saved = show_game(&mut dock);
        assert_eq!(front(&dock, Tab::Game), Tab::Game);
        restore_front(&mut dock, saved);
        assert_eq!(front(&dock, Tab::Game), Tab::Scene);
        assert_eq!(dock.find_active_focused().map(|(_, t)| *t), Some(Tab::Inspector));

        // A tab closed during the run is left closed.
        open_tab(&mut dock, Tab::Material);
        let saved = show_game(&mut dock);
        let material = dock.find_tab(&Tab::Material).unwrap();
        dock.remove_tab(material);
        restore_front(&mut dock, saved);
        assert!(dock.find_tab(&Tab::Material).is_none());
    }
}
