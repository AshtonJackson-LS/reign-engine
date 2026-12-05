//! Prefabs in the editor: Prefab Mode, the instance header and overrides
//! in the Inspector, making prefabs from objects, and keeping instances in
//! step when a prefab changes.
//!
//! **Prefab Mode** edits a prefab on its own: the open scene is set aside
//! (with its undo history and selection) and the prefab's objects take its
//! place in the Hierarchy and Inspector. The Scene view draws the prefab's
//! objects through the renderer, with the normal Scene tools, under a bar
//! with **< Scene** (brings the scene back and re-stamps its instances),
//! **Save** (also Ctrl+S) and **Auto Save**. Prefab Mode has its own
//! Scene-view camera, framed on the prefab; the scene's comes back after.

use egui::{RichText, Ui};
use reign_assets::prefab::{self, PrefabInstance, PrefabLookup};
use reign_assets::{AssetDb, Guid, Handle, Prefab};
use reign_scene::{ObjectId, Scene};

use crate::SceneView;
use crate::history::History;

/// What the open scene was before Prefab Mode took its place.
pub(crate) struct PrefabMode {
    pub guid: Guid,
    pub name: String,
    pub scene: Scene,
    pub history: History,
    pub saved: Option<u64>,
    pub selected: Option<ObjectId>,
    /// The scene's Scene-view camera, put back on leaving.
    pub view: SavedView,
}

/// The prefab instance an object belongs to (itself or the nearest
/// ancestor that is one and made it).
pub(crate) fn instance_root(scene: &Scene, id: ObjectId) -> Option<ObjectId> {
    let mut at = Some(id);
    while let Some(a) = at {
        if let Some(inst) = scene.get::<PrefabInstance>(a)
            && (a == id || inst.path_of(id).is_some())
        {
            return Some(a);
        }
        at = scene.parent(a);
    }
    None
}

/// What the Inspector shows about an object's prefab.
pub(crate) struct PrefabInfo {
    pub root: ObjectId,
    pub guid: Guid,
    pub name: String,
    /// Overridden properties of the selected object (`Component.field`,
    /// `GameObject.name`, ...).
    pub overridden: Vec<String>,
    /// Whether the instance overrides anything at all.
    pub any: bool,
}

pub(crate) fn info(
    scene: &mut Scene,
    id: ObjectId,
    lookup: &dyn PrefabLookup,
    db: &AssetDb,
) -> Option<PrefabInfo> {
    let root = instance_root(scene, id)?;
    let inst = scene.get::<PrefabInstance>(root)?.clone();
    let path = inst.path_of(id).cloned().unwrap_or_default();
    let fresh = prefab::overrides(scene, root, lookup).ok()?;
    let mut overridden: Vec<String> =
        fresh.overrides.iter().filter(|o| o.object == path).map(|o| o.path.clone()).collect();
    overridden.extend(fresh.added.iter().filter(|a| a.object == path).map(|a| a.component.clone()));
    let name = db.path(inst.prefab.guid).unwrap_or_else(|| "missing prefab".into());
    Some(PrefabInfo { root, guid: inst.prefab.guid, name, overridden, any: fresh.has_overrides() })
}

/// Stores every saved instance's overrides on it (after an edit), so a
/// later change to its prefab keeps them.
pub(crate) fn sync_all(scene: &mut Scene, lookup: &dyn PrefabLookup) {
    let roots: Vec<ObjectId> = scene
        .walk()
        .into_iter()
        .filter(|id| {
            scene.object(*id).is_some_and(|o| !o.dont_save) && scene.has::<PrefabInstance>(*id)
        })
        .collect();
    for root in roots {
        let _ = prefab::sync_overrides(scene, root, lookup);
    }
}

/// Re-stamps every saved instance of `guid` (every prefab, for `None`) in
/// `scene` from the current prefab, keeping its stored overrides. Objects placed
/// by the game at runtime are left alone. Returns how many changed.
pub(crate) fn refresh_instances(
    scene: &mut Scene,
    guid: Option<Guid>,
    lookup: &dyn PrefabLookup,
) -> usize {
    let roots: Vec<ObjectId> = scene
        .walk()
        .into_iter()
        .filter(|id| {
            scene.object(*id).is_some_and(|o| !o.dont_save)
                && scene
                    .get::<PrefabInstance>(*id)
                    .is_some_and(|i| guid.is_none_or(|g| i.prefab.guid == g))
        })
        .collect();
    let mut changed = 0;
    for root in roots {
        match prefab::refresh(scene, root, lookup) {
            Ok(()) => changed += 1,
            Err(e) => log::warn!("couldn't update a prefab instance: {e}"),
        }
    }
    changed
}

/// Saves the tree at `id` as a new prefab in `folder`, and makes the
/// object an instance of it. Returns the new prefab's path.
pub(crate) fn create(
    scene: &mut Scene,
    id: ObjectId,
    folder: &str,
    db: &AssetDb,
    lookup: &dyn PrefabLookup,
) -> Result<String, String> {
    let text = prefab::prefab_from(scene, id, lookup)?;
    let stem: String = scene
        .name(id)
        .unwrap_or("Prefab")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
        .collect();
    let base = if folder.is_empty() { String::new() } else { format!("{folder}/") };
    let mut path = format!("{base}{stem}.prefab.ron");
    let mut n = 2;
    while db.guid(&path).is_some() {
        path = format!("{base}{stem}_{n}.prefab.ron");
        n += 1;
    }
    let guid = db.create(&path, text.as_bytes()).map_err(|e| e.to_string())?;
    prefab::make_instance(scene, id, Handle::<Prefab>::new(guid), lookup)?;
    Ok(path)
}

/// The prefab's objects, ready to edit on their own: the root is a plain
/// object, nested prefabs stay instances.
pub(crate) fn open(guid: Guid, lookup: &dyn PrefabLookup) -> Result<Scene, String> {
    let template = lookup.template(Handle::new(guid))?;
    let mut scene = template.scene.clone();
    prefab::unpack(&mut scene, template.root);
    Ok(scene)
}

/// The prefab file for a scene edited in Prefab Mode.
pub(crate) fn save_text(scene: &Scene, lookup: &dyn PrefabLookup) -> Result<String, String> {
    let root = *scene.roots().first().ok_or("the prefab has no objects")?;
    prefab::prefab_from(scene, root, lookup)
}

/// The scene's Scene-view camera and 2D/3D mode, kept while Prefab Mode
/// looks at the prefab through a camera of its own.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SavedView {
    pub camera: Option<SceneView>,
    pub three_d: bool,
}

impl SavedView {
    /// Puts this view in the Scene view's place (`camera`, `three_d`) and
    /// returns the one it replaced: entering Prefab Mode keeps the scene's,
    /// leaving puts it back.
    pub(crate) fn swap_into(self, camera: &mut Option<SceneView>, three_d: &mut bool) -> Self {
        let was = SavedView { camera: camera.take(), three_d: *three_d };
        *camera = self.camera;
        *three_d = self.three_d;
        was
    }
}

/// A camera framed on the prefab: the 2D view round every object's box
/// (`boxes`, world pixels `(x, y, w, h)`), the 3D orbit round every 3D
/// object's sphere (`spheres`, centre and radius). The second value is
/// whether to look in 3D: when the prefab has 3D objects.
pub(crate) fn framed(
    boxes: &[(f32, f32, f32, f32)],
    spheres: &[([f32; 3], f32)],
) -> (SceneView, bool) {
    let mut view = SceneView::new((0.0, 0.0));
    if let Some(first) = boxes.first() {
        let (mut x0, mut y0, mut x1, mut y1) =
            (first.0, first.1, first.0 + first.2, first.1 + first.3);
        for &(x, y, w, h) in &boxes[1..] {
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + w), y1.max(y + h));
        }
        view.focus((x0, y0, x1 - x0, y1 - y0));
    } else {
        // Nothing to frame: the root's origin in the middle.
        let (w, h) = view.size();
        view.origin = (-w / 2.0, -h / 2.0);
    }
    if let Some(&(first, r)) = spheres.first() {
        let mut lo = first.map(|v| v - r);
        let mut hi = first.map(|v| v + r);
        for &(c, r) in &spheres[1..] {
            for i in 0..3 {
                lo[i] = lo[i].min(c[i] - r);
                hi[i] = hi[i].max(c[i] + r);
            }
        }
        let centre = [0, 1, 2].map(|i| (lo[i] + hi[i]) / 2.0);
        let half = [0, 1, 2].map(|i| (hi[i] - lo[i]) / 2.0);
        let radius = (half[0] * half[0] + half[1] * half[1] + half[2] * half[2]).sqrt();
        view.orbit.focus(centre, radius);
    }
    (view, !spheres.is_empty())
}

/// Whether Auto Save should write the prefab now: it's on, there's an
/// unsaved change, and the edit is finished (no drag held, no text field
/// being typed in, so a drag or a name is one write, not one a frame).
pub(crate) fn auto_save_due(
    auto_save: bool,
    dirty: bool,
    pointer_down: bool,
    typing: bool,
) -> bool {
    auto_save && dirty && !pointer_down && !typing
}

/// Puts `id`, a new object at the top of the prefab's tree, under the
/// prefab's root, keeping where it is: a prefab saves one root, so another
/// root would be lost on save.
pub(crate) fn adopt(scene: &mut Scene, id: ObjectId) {
    let Some(&root) = scene.roots().first() else { return };
    if id != root && scene.parent(id).is_none() {
        scene.set_parent_keep_world(id, Some(root), None);
    }
}

/// What the Prefab Mode bar's buttons asked for.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct HeaderClicks {
    pub back: bool,
    pub save: bool,
}

/// The bar over the Scene tab in Prefab Mode: back to the scene, the
/// prefab's name (with `*` while unsaved), Save and the Auto Save switch.
pub(crate) fn header(ui: &mut Ui, name: &str, dirty: bool, auto_save: &mut bool) -> HeaderClicks {
    let mut clicks = HeaderClicks::default();
    egui::Frame::NONE
        .fill(ui.visuals().faint_bg_color)
        .inner_margin(egui::Margin::symmetric(6, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                clicks.back = ui.button("< Scene").on_hover_text("Back to the scene").clicked();
                ui.label(
                    RichText::new(format!("Prefab: {name}{}", if dirty { " *" } else { "" }))
                        .strong(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.checkbox(auto_save, "Auto Save")
                        .on_hover_text("Save the prefab after each change");
                    clicks.save = ui
                        .add_enabled(dirty, egui::Button::new("Save"))
                        .on_hover_text("Save the prefab (Ctrl+S)")
                        .clicked();
                });
            });
        });
    clicks
}

#[cfg(test)]
mod tests {
    use reign_assets::prefab::MemoryPrefabs;
    use reign_scene::{Component, ComponentRegistry};
    use serde::{Deserialize, Serialize};

    use super::*;

    #[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
    struct Hp {
        max: i32,
    }

    fn lookup(max: i32) -> MemoryPrefabs {
        let mut registry = ComponentRegistry::new();
        registry.register::<Hp>();
        let mut p = MemoryPrefabs::new(registry);
        let mut s = Scene::new();
        let root = s.spawn("Thing");
        s.insert(root, Hp { max });
        let child = s.spawn_child(root, "Part");
        s.insert(child, Hp { max: 1 });
        p.texts.insert(Guid(7), s.to_ron().unwrap());
        p
    }

    #[test]
    fn objects_find_their_instance_and_instances_follow_their_prefab() {
        let old = lookup(5);
        let mut scene = Scene::new();
        let root = scene.spawn("Placed");
        scene.insert(root, PrefabInstance::new(Handle::new(Guid(7))));
        prefab::expand(&mut scene, root, &old).unwrap();
        let part = scene.children(root)[0];
        assert_eq!(instance_root(&scene, part), Some(root));
        assert_eq!(instance_root(&scene, root), Some(root));
        // An override on the part, then the prefab changes underneath.
        scene.get_mut::<Hp>(part).unwrap().max = 9;
        let new = lookup(50);
        sync_all(&mut scene, &old);
        assert_eq!(refresh_instances(&mut scene, Some(Guid(7)), &new), 1);
        assert_eq!(scene.get::<Hp>(root).unwrap().max, 50, "follows the prefab");
        let part = scene.children(root)[0];
        assert_eq!(scene.get::<Hp>(part).unwrap().max, 9, "keeps the override");
        // Prefab Mode opens the prefab with a plain root, and saves it back.
        let opened = open(Guid(7), &new).unwrap();
        let r = opened.roots()[0];
        assert!(!opened.has::<PrefabInstance>(r));
        assert!(save_text(&opened, &new).unwrap().contains("max: 50"));
    }

    #[test]
    fn prefab_mode_frames_every_object_and_looks_in_3d_only_for_3d_prefabs() {
        // Two boxes: the view holds both, centred on them.
        let (view, three_d) = framed(&[(0.0, 0.0, 16.0, 16.0), (100.0, 40.0, 20.0, 20.0)], &[]);
        assert!(!three_d);
        let (w, h) = view.size();
        let centre = (view.origin.0 + w / 2.0, view.origin.1 + h / 2.0);
        assert!((centre.0 - 60.0).abs() < 0.01 && (centre.1 - 30.0).abs() < 0.01, "{centre:?}");
        assert!(w >= 120.0 && h >= 60.0, "fits both: {w}x{h}");
        // Nothing to frame: the origin in the middle, at 100%.
        let (empty, _) = framed(&[], &[]);
        assert_eq!(empty.zoom, 1.0);
        let (w, h) = empty.size();
        assert_eq!((empty.origin.0 + w / 2.0, empty.origin.1 + h / 2.0), (0.0, 0.0));
        // 3D objects: the orbit circles the middle of their spheres.
        let (view, three_d) = framed(&[], &[([0.0, 0.0, 0.0], 1.0), ([4.0, 0.0, 0.0], 1.0)]);
        assert!(three_d);
        assert_eq!(view.orbit.target, [2.0, 0.0, 0.0]);
        assert!(view.orbit.distance > 3.0, "backed off to fit: {}", view.orbit.distance);
    }

    #[test]
    fn auto_save_waits_for_a_finished_change() {
        assert!(auto_save_due(true, true, false, false));
        assert!(!auto_save_due(false, true, false, false), "switched off");
        assert!(!auto_save_due(true, false, false, false), "nothing to save");
        assert!(!auto_save_due(true, true, true, false), "mid-drag");
        assert!(!auto_save_due(true, true, false, true), "typing a name");
    }

    #[test]
    fn new_objects_in_a_prefab_go_under_its_root() {
        let mut scene = Scene::new();
        let root = scene.spawn("Root");
        scene.set_world_position(root, reign_core::FxVec2::from_px(10, 0));
        let loose = scene.spawn("Loose");
        scene.set_world_position(loose, reign_core::FxVec2::from_px(30, 5));
        adopt(&mut scene, loose);
        assert_eq!(scene.roots(), &[root]);
        assert_eq!(scene.parent(loose), Some(root));
        assert_eq!(scene.world_position(loose), reign_core::FxVec2::from_px(30, 5), "stays put");
        adopt(&mut scene, root);
        assert_eq!(scene.roots(), &[root], "the root stays the root");
    }

    #[test]
    fn leaving_prefab_mode_puts_the_scene_camera_back() {
        let mut scene_cam = SceneView::new((5.0, 6.0));
        scene_cam.zoom = 2.0;
        let (mut camera, mut three_d) = (Some(scene_cam), false);
        // Entering: the prefab's own camera, in 3D; the scene's is kept.
        let (prefab_cam, _) = framed(&[(0.0, 0.0, 16.0, 16.0)], &[]);
        let kept = SavedView { camera: Some(prefab_cam), three_d: true }
            .swap_into(&mut camera, &mut three_d);
        assert!(three_d);
        assert_eq!(camera.map(|c| c.origin), Some(prefab_cam.origin));
        // Moving round the prefab doesn't touch the kept camera.
        if let Some(c) = &mut camera {
            c.origin = (999.0, 999.0);
        }
        // Leaving: the scene's camera and 2D mode exactly as they were.
        kept.swap_into(&mut camera, &mut three_d);
        assert!(!three_d);
        let back = camera.expect("the scene's camera");
        assert_eq!((back.origin, back.zoom), ((5.0, 6.0), 2.0));
        // A scene that never had a camera gets none back (it's seeded anew).
        let (mut camera, mut three_d) = (None, false);
        let kept = SavedView { camera: Some(prefab_cam), three_d: false }
            .swap_into(&mut camera, &mut three_d);
        kept.swap_into(&mut camera, &mut three_d);
        assert!(camera.is_none());
    }
}
