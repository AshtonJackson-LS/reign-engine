//! The Hierarchy: the scene's objects as a tree, built from parents and
//! children. Select, toggle active, drag onto another object to reparent
//! (or onto empty space for the top level), and right-click to create,
//! duplicate or delete. Typing in the search box shows only the objects
//! whose names match, as a flat list. Double-click frames an object in the
//! Scene view, as in Unity; F2 or Ctrl/Cmd+I renames it.

use egui::collapsing_header::{CollapsingState, paint_default_icon};
use egui::{Color32, RichText, Sense, Ui, UiBuilder};
use reign_scene::{ObjectId, Scene};

use crate::create::{self, CreateRequest};

/// An object being renamed in place, and the text typed so far.
#[derive(Clone, Debug)]
pub struct Rename {
    pub id: ObjectId,
    pub text: String,
    /// Give the text box the keyboard on its first frame.
    pub focus: bool,
}

impl Rename {
    pub fn start(scene: &Scene, id: ObjectId) -> Option<Rename> {
        Some(Rename { id, text: scene.name(id)?.to_owned(), focus: true })
    }
}

/// The Hierarchy's own state between frames.
#[derive(Clone, Debug, Default)]
pub struct HierarchyState {
    pub rename: Option<Rename>,
    pub search: String,
    /// A row was double-clicked: frame the selection in the Scene view.
    pub frame: bool,
    /// A row was double-clicked: open it in its own tab, if it has one
    /// (a canvas's UI in the Canvas tab).
    pub open: bool,
    plain: PlainRows,
}

/// Objects whose names contain `query`, ignoring case, in tree order.
pub fn search(scene: &Scene, query: &str) -> Vec<ObjectId> {
    let query = query.trim().to_lowercase();
    scene
        .walk()
        .into_iter()
        .filter(|&id| scene.name(id).is_some_and(|name| name.to_lowercase().contains(&query)))
        .collect()
}

/// Draws the tree and applies what was done to it. Returns a label for the
/// undo step when something changed.
pub fn hierarchy(
    ui: &mut Ui,
    scene: &mut Scene,
    selected: &mut Option<ObjectId>,
    editable: bool,
    items: &[String],
    create: &mut Option<CreateRequest>,
    state: &mut HierarchyState,
) -> Option<String> {
    let mut edit = None;
    ui.add_enabled_ui(editable, |ui| {
        ui.horizontal(|ui| {
            ui.menu_button("+ Create", |ui| create::menu(ui, items, None, create))
                .response
                .on_hover_text("Create an object at the top level (or right-click the tree)");
            ui.weak(format!("{} objects", scene.len()));
        });
        let was_searching = !state.search.trim().is_empty();
        search_box(ui, &mut state.search);
        let searching = !state.search.trim().is_empty();
        ui.separator();
        let mut ops = Ops::default();
        state.plain.refresh(scene);
        let mut menus = Menus {
            plain: &state.plain.rows,
            items,
            create: &mut *create,
            rename: &mut state.rename,
            flat: searching,
            // Back from a search: open the tree down to what was picked.
            reveal: if was_searching && !searching { *selected } else { None },
            row_height: None,
        };
        let found;
        let shown = if searching {
            found = search(scene, &state.search);
            if found.is_empty() {
                ui.weak("No objects match");
            }
            &found[..]
        } else {
            scene.roots()
        };
        rows(ui, scene, shown, selected, &mut ops, &mut menus);
        // Dropping below the tree moves an object to the top level, and
        // right-clicking there creates one.
        let space = ui.available_size().max(egui::vec2(0.0, 32.0));
        let (rect, response) = ui.allocate_exact_size(space, Sense::click());
        response.context_menu(|ui| create::menu(ui, items, None, create));
        if response.clicked() {
            *selected = None;
        }
        if response.dnd_hover_payload::<ObjectId>().is_some() {
            let stroke = (1.0, Color32::GRAY);
            ui.painter().rect_stroke(rect.shrink(2.0), 2.0, stroke, egui::StrokeKind::Inside);
        }
        if let Some(dragged) = response.dnd_release_payload::<ObjectId>() {
            ops.reparent = Some((*dragged, None));
        }
        state.frame |= ops.frame;
        state.open |= ops.frame;
        if let Some(label) = apply(scene, selected, ops) {
            edit = Some(label);
        }
    });
    edit
}

/// What the rows asked for, applied once the tree is drawn.
#[derive(Default)]
struct Ops {
    reparent: Option<(ObjectId, Option<ObjectId>)>,
    duplicate: Option<ObjectId>,
    delete: Option<ObjectId>,
    /// An object and its new name.
    rename: Option<(ObjectId, String)>,
    /// An object and whether it should be active.
    active: Option<(ObjectId, bool)>,
    /// A row was double-clicked.
    frame: bool,
}

/// The search field. Esc or the clear button empties it.
fn search_box(ui: &mut Ui, search: &mut String) {
    ui.horizontal(|ui| {
        let clear_width = if search.is_empty() { 0.0 } else { 24.0 };
        let field = ui.add(
            egui::TextEdit::singleline(search)
                .hint_text("Search")
                .desired_width(ui.available_width() - clear_width),
        );
        let escaped = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape));
        let cleared = !search.is_empty() && ui.small_button("✕").on_hover_text("Clear").clicked();
        if escaped || cleared {
            search.clear();
        }
    });
}

/// The Create menu's items, what the menus and rename asked for, and how
/// rows are laid out.
struct Menus<'a> {
    /// [`PlainRows::rows`].
    plain: &'a [bool],
    items: &'a [String],
    create: &'a mut Option<CreateRequest>,
    rename: &'a mut Option<Rename>,
    /// Search results: one row per object, no children under it.
    flat: bool,
    /// Open the tree down to this object.
    reveal: Option<ObjectId>,
    /// How tall a row is, once one has been drawn this frame: rows scrolled
    /// out of sight only take up this much space.
    row_height: Option<f32>,
}

impl Menus<'_> {
    /// Whether an object's row, with its top at `top`, is out of the sight
    /// that `seen` is, and so needn't be made. Not while its name is being
    /// typed: the box has the keyboard only while it's drawn.
    fn hidden(&self, id: ObjectId, name: &str, top: f32, seen: egui::Rangef) -> bool {
        self.row_height.is_some_and(|height| top + height < seen.min || top > seen.max)
            && self.rename.as_ref().is_none_or(|r| r.id != id)
            && !name.contains('\n')
    }
}

/// Which objects' rows are sure to be one plain row: no children, and a name
/// on one line. Kept beside the scene, so passing thousands of rows out of
/// sight doesn't mean a look at each object.
#[derive(Clone, Debug, Default)]
struct PlainRows {
    /// By the object's slot.
    rows: Vec<bool>,
    /// The scene's object stamps when `rows` was right.
    stamps: Vec<u64>,
    newest: u64,
}

impl PlainRows {
    fn refresh(&mut self, scene: &Scene) {
        if self.newest == scene.objects_stamp() {
            return;
        }
        self.newest = scene.objects_stamp();
        let now = scene.object_stamps();
        self.stamps.resize(now.len(), 0);
        self.rows.resize(now.len(), false);
        for (slot, now) in now.iter().enumerate() {
            if self.stamps[slot] != *now {
                self.stamps[slot] = *now;
                let object = scene.object_in_slot(slot);
                self.rows[slot] =
                    object.is_some_and(|o| o.children().is_empty() && !o.name.contains('\n'));
            }
        }
    }
}

/// Whether an object's children are shown, and how far the row's arrow has
/// turned.
fn tree_state(ui: &Ui, id: ObjectId, children: usize) -> CollapsingState {
    let id = ui.make_persistent_id(("hierarchy", id));
    CollapsingState::load_with_default_open(ui.ctx(), id, children <= 16)
}

/// The rows of `ids` and of what's open under them. Rows scrolled out of
/// sight only leave room: a scene has thousands.
fn rows(
    ui: &mut Ui,
    scene: &Scene,
    ids: &[ObjectId],
    selected: &mut Option<ObjectId>,
    ops: &mut Ops,
    menus: &mut Menus,
) {
    let seen = ui.clip_rect().y_range();
    let spacing = ui.spacing().item_spacing.y;
    // Opening the way to an object goes through every row.
    let opening = menus.reveal.is_some() || menus.rename.as_ref().is_some_and(|r| r.focus);
    let renamed = menus.rename.as_ref().map(|r| r.id);
    // The height of the rows left out since the last one made, and where
    // they start.
    let mut gap = 0.0;
    let mut top = ui.cursor().top();
    for &id in ids {
        if let Some(height) = menus.row_height
            && !opening
            && menus.plain.get(id.index as usize) == Some(&true)
            && (top + gap + height < seen.min || top + gap > seen.max)
            && renamed != Some(id)
        {
            gap += height + spacing;
            continue;
        }
        let object = scene.object(id).expect("listed");
        if let Some(height) = menus.row_height
            && !opening
            && menus.hidden(id, &object.name, top + gap, seen)
        {
            let children = object.children().len();
            let single = children == 0 || menus.flat || {
                let state = tree_state(ui, id, children);
                !state.is_open() && state.openness(ui.ctx()) <= 0.0
            };
            if single {
                gap += height + spacing;
                continue;
            }
        }
        if gap > 0.0 {
            ui.allocate_space(egui::vec2(0.0, gap - spacing));
            gap = 0.0;
        }
        row(ui, scene, id, selected, ops, menus);
        top = ui.cursor().top();
    }
    if gap > 0.0 {
        ui.allocate_space(egui::vec2(0.0, gap - spacing));
    }
}

fn row(
    ui: &mut Ui,
    scene: &Scene,
    id: ObjectId,
    selected: &mut Option<ObjectId>,
    ops: &mut Ops,
    menus: &mut Menus,
) {
    let items = menus.items;
    let object = scene.object(id).expect("listed");
    let children = object.children();
    let name = &object.name;
    let header = |ui: &mut Ui,
                  ops: &mut Ops,
                  selected: &mut Option<ObjectId>,
                  create: &mut Option<CreateRequest>,
                  rename: &mut Option<Rename>| {
        let mut active = object.active;
        if ui.checkbox(&mut active, "").on_hover_text("Active").changed() {
            ops.active = Some((id, active));
        }
        if let Some(r) = rename.as_mut().filter(|r| r.id == id) {
            let edit = ui.add(egui::TextEdit::singleline(&mut r.text).desired_width(160.0));
            if r.focus {
                edit.request_focus();
                // Select all, so typing replaces the old name.
                if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), edit.id) {
                    let all = egui::text::CCursorRange::two(
                        egui::text::CCursor::new(0),
                        egui::text::CCursor::new(r.text.chars().count()),
                    );
                    state.cursor.set_char_range(Some(all));
                    state.store(ui.ctx(), edit.id);
                }
                r.focus = false;
            } else if edit.lost_focus() {
                let cancelled = ui.input(|i| i.key_pressed(egui::Key::Escape));
                let name = r.text.trim().to_owned();
                if !cancelled && !name.is_empty() {
                    ops.rename = Some((id, name));
                }
                *rename = None;
            }
            return;
        }
        let mut text = RichText::new(name);
        if !scene.is_active(id) {
            text = text.weak();
        }
        if object.dont_save {
            text = text.italics();
        }
        let response =
            ui.selectable_label(*selected == Some(id), text).interact(Sense::click_and_drag());
        if response.clicked() || response.drag_started() {
            *selected = Some(id);
        }
        if response.drag_started() {
            response.dnd_set_drag_payload(id);
        }
        if response.dnd_hover_payload::<ObjectId>().is_some_and(|d| *d != id) {
            ui.painter().rect_stroke(
                response.rect,
                2.0,
                (1.0, Color32::LIGHT_BLUE),
                egui::StrokeKind::Inside,
            );
        }
        if let Some(dragged) = response.dnd_release_payload::<ObjectId>()
            && *dragged != id
        {
            ops.reparent = Some((*dragged, Some(id)));
        }
        if response.double_clicked() {
            *selected = Some(id);
            ops.frame = true;
        }
        response.context_menu(|ui| {
            ui.menu_button("Create", |ui| create::menu(ui, items, Some(id), create));
            ui.separator();
            if ui.button("Rename  (F2)").clicked() {
                *rename = Some(Rename { id, text: name.clone(), focus: true });
                ui.close();
            }
            if ui.button("Duplicate  (Ctrl+D)").clicked() {
                ops.duplicate = Some(id);
                ui.close();
            }
            if ui.button("Delete  (Del)").clicked() {
                ops.delete = Some(id);
                ui.close();
            }
        });
    };
    // Each row's widgets are named after its object, not counted from the
    // top, so skipping rows above doesn't change which widget is which.
    let place = || UiBuilder::new().id(egui::Id::new(("hierarchy row", id)));
    if children.is_empty() || menus.flat {
        let row = ui.scope_builder(place(), |ui| {
            ui.horizontal(|ui| {
                if !menus.flat {
                    // Line up with rows that have a collapse arrow.
                    ui.add_space(ui.spacing().icon_width + ui.spacing().item_spacing.x);
                }
                header(ui, ops, selected, menus.create, menus.rename);
            });
        });
        menus.row_height = Some(row.response.rect.height());
    } else {
        let mut state = tree_state(ui, id, children.len());
        // Open the way to an object about to be renamed, or just found.
        let renaming = menus.rename.as_ref().filter(|r| r.focus).map(|r| r.id);
        if renaming.or(menus.reveal).is_some_and(|target| scene.is_ancestor(id, target)) {
            state.set_open(true);
        }
        let hidden = menus.hidden(id, name, ui.cursor().top(), ui.clip_rect().y_range());
        if let Some(height) = menus.row_height.filter(|_| hidden) {
            ui.allocate_space(egui::vec2(0.0, height));
        } else {
            let row = ui.scope_builder(place(), |ui| {
                ui.horizontal(|ui| {
                    // As `CollapsingState::show_header` lays it out.
                    let spacing = ui.spacing().item_spacing;
                    ui.spacing_mut().item_spacing.x = 0.0;
                    state.show_toggle_button(ui, paint_default_icon);
                    ui.spacing_mut().item_spacing = spacing;
                    header(ui, ops, selected, menus.create, menus.rename);
                });
            });
            menus.row_height = Some(row.response.rect.height());
        }
        state.show_body_unindented(ui, |ui| {
            ui.indent(("hierarchy body", id), |ui| {
                rows(ui, scene, children, selected, ops, menus);
            });
        });
    }
}

fn apply(scene: &mut Scene, selected: &mut Option<ObjectId>, ops: Ops) -> Option<String> {
    if let Some((id, name)) = ops.rename
        && let Some(object) = scene.object_mut(id)
        && object.name != name
    {
        object.name = name;
        return Some("Rename".to_owned());
    }
    if let Some((id, parent)) = ops.reparent {
        // Refused (and nothing changes) if it would make a loop.
        return scene.set_parent_keep_world(id, parent, None).then(|| "Reparent".to_owned());
    }
    if let Some(id) = ops.duplicate {
        *selected = scene.duplicate(id);
        return Some("Duplicate".to_owned());
    }
    if let Some(id) = ops.delete {
        scene.despawn(id);
        if selected.is_some_and(|s| !scene.contains(s)) {
            *selected = None;
        }
        return Some("Delete".to_owned());
    }
    let (id, active) = ops.active?;
    scene.object_mut(id)?.active = active;
    Some("Toggle active".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Draws the Hierarchy for one frame with `events` as input.
    fn frame(
        ctx: &egui::Context,
        scene: &mut Scene,
        selected: &mut Option<ObjectId>,
        rename: &mut Option<Rename>,
        events: Vec<egui::Event>,
    ) -> Option<String> {
        let input = egui::RawInput { events, ..Default::default() };
        let mut edit = None;
        let mut create = None;
        let mut state = HierarchyState { rename: rename.take(), ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| {
            edit = hierarchy(ui, scene, selected, true, &[], &mut create, &mut state);
        });
        *rename = state.rename;
        // Nothing draws these frames; egui panics if the font texture it
        // made is dropped without being uploaded or cleared.
        output.textures_delta.clear();
        edit
    }

    fn key(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn renaming_in_place_replaces_the_name() {
        let ctx = egui::Context::default();
        let mut scene = Scene::new();
        let parent = scene.spawn("Parent");
        let id = scene.spawn_child(parent, "GameObject");
        let mut selected = Some(id);
        let mut rename = Rename::start(&scene, id);
        // The box opens with the old name selected, so typing replaces it.
        frame(&ctx, &mut scene, &mut selected, &mut rename, vec![]);
        frame(&ctx, &mut scene, &mut selected, &mut rename, vec![egui::Event::Text("Hero".into())]);
        assert_eq!(rename.as_ref().map(|r| r.text.as_str()), Some("Hero"));
        let edit = frame(&ctx, &mut scene, &mut selected, &mut rename, vec![key(egui::Key::Enter)]);
        assert_eq!(edit.as_deref(), Some("Rename"));
        assert_eq!(scene.name(id), Some("Hero"));
        assert!(rename.is_none());
    }

    #[test]
    fn search_finds_names_anywhere_in_the_tree_ignoring_case() {
        let mut scene = Scene::new();
        let level = scene.spawn("Level");
        let player = scene.spawn_child(level, "Player");
        let enemy = scene.spawn("Enemy");
        let gun = scene.spawn_child(enemy, "Enemy Gun");
        assert_eq!(search(&scene, "PLAY"), [player]);
        assert_eq!(search(&scene, " enemy "), [enemy, gun]);
        assert!(search(&scene, "boss").is_empty());
    }

    /// 5,000 objects, and one parent whose children start closed.
    fn big_scene() -> (Scene, Vec<ObjectId>) {
        let mut scene = Scene::new();
        let ids = (0..5000).map(|i| scene.spawn(format!("Crate {i}"))).collect();
        (scene, ids)
    }

    #[test]
    fn drawing_the_tree_changes_nothing() {
        // Touching an object counts as a change to the scene, which makes
        // the renderer and the scripts look everything over again.
        let ctx = egui::Context::default();
        let (mut scene, ids) = big_scene();
        scene.spawn_child(ids[3], "Lid");
        let before = scene.revision();
        for _ in 0..3 {
            frame(&ctx, &mut scene, &mut None, &mut None, vec![]);
        }
        assert_eq!(scene.revision(), before);
    }

    /// Draws the tree in a scroll area at `offset`; returns the height of
    /// its content, and how many shapes were painted.
    fn scrolled(ctx: &egui::Context, scene: &mut Scene, offset: f32) -> (f32, usize) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(300.0, 400.0),
            )),
            ..Default::default()
        };
        let mut height = 0.0;
        let mut state = HierarchyState::default();
        let mut output = ctx.run_ui(input, |ui| {
            let area = egui::ScrollArea::vertical().vertical_scroll_offset(offset);
            height = area
                .show(ui, |ui| {
                    hierarchy(ui, scene, &mut None, true, &[], &mut None, &mut state);
                })
                .content_size
                .y;
        });
        output.textures_delta.clear();
        (height, output.shapes.len())
    }

    #[test]
    fn only_rows_in_sight_are_drawn_and_the_scroll_bar_does_not_notice() {
        let ctx = egui::Context::default();
        let (mut scene, ids) = big_scene();
        for i in 0..40 {
            scene.spawn_child(ids[2000], format!("Lid {i}"));
            scene.spawn_child(ids[1000 + i], "Lid");
        }
        scrolled(&ctx, &mut scene, 0.0);
        let (top, shapes) = scrolled(&ctx, &mut scene, 0.0);
        assert!(shapes < 400, "{shapes} shapes for the few rows that fit");
        // As tall wherever it's scrolled to, so the bar holds still.
        for offset in [500.0, 25_000.0, 60_000.0, top] {
            scrolled(&ctx, &mut scene, offset);
            let (height, shapes) = scrolled(&ctx, &mut scene, offset);
            assert!((height - top).abs() < 1.0, "{height} at {offset}, {top} at the top");
            assert!((10..400).contains(&shapes), "{shapes} shapes at {offset}");
        }
    }

    #[test]
    fn plain_rows_follow_the_scene() {
        let (mut scene, ids) = big_scene();
        let mut plain = PlainRows::default();
        let mut is = |scene: &Scene, id: ObjectId| {
            plain.refresh(scene);
            plain.rows[id.index as usize]
        };
        assert!(is(&scene, ids[5]) && is(&scene, ids[6]));
        let child = scene.spawn_child(ids[5], "Lid");
        assert!(!is(&scene, ids[5]) && is(&scene, child));
        let before = scene.clone();
        scene.despawn(child);
        assert!(is(&scene, ids[5]) && !is(&scene, child));
        scene.object_mut(ids[6]).unwrap().name = "two\nlines".into();
        assert!(!is(&scene, ids[6]));
        assert!(is(&before, ids[6]) && !is(&before, ids[5]), "Play stopped: as it was");
    }

    #[test]
    fn escape_keeps_the_old_name() {
        let ctx = egui::Context::default();
        let mut scene = Scene::new();
        let id = scene.spawn("Crate");
        let mut selected = Some(id);
        let mut rename = Rename::start(&scene, id);
        frame(&ctx, &mut scene, &mut selected, &mut rename, vec![]);
        frame(&ctx, &mut scene, &mut selected, &mut rename, vec![egui::Event::Text("Oops".into())]);
        let edit =
            frame(&ctx, &mut scene, &mut selected, &mut rename, vec![key(egui::Key::Escape)]);
        assert_eq!(edit, None);
        assert_eq!(scene.name(id), Some("Crate"));
        assert!(rename.is_none());
    }
}
