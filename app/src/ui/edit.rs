//! The UI in the editor: showing overlay canvases in the 2D Scene view,
//! picking elements there, moving and resizing them and their anchors,
//! GameObject → UI, and the Canvas tab's design and flow views.
//!
//! A prefab of a UI element (a button with no canvas of its own) is shown
//! on a stand-in canvas: see [`preview_scene`].
//!
//! The Scene view shows an overlay canvas where the game would: laid out
//! for a screen the game window's size (Project Settings), over the game
//! camera's view, with the letterbox around it. Everything here is in
//! world pixels of that picture; the RectTransforms it writes are in
//! canvas pixels.

use std::borrow::Cow;

use reign::assets::{Guid, Handle};
use reign::core::{Fx, FxVec2};
use reign::render::{VIEW_WIDTH, integer_viewport};
use reign::scene::{ObjectId, Rgba8, Scene};

use super::layout::{Element, Rect, UiLayout, design_layout, font_cells, layout, unplace};
use super::*;

/// How screen pixels of the preview screen map onto the world: world =
/// `origin` + (screen − `viewport`) × `k`.
#[derive(Clone, Copy, Debug)]
struct Preview {
    origin: (f32, f32),
    viewport: (f32, f32),
    k: f32,
}

impl Preview {
    fn new(scene: &Scene, screen: (u32, u32)) -> Self {
        let (vx, vy, vw, _) = integer_viewport(screen.0.max(1), screen.1.max(1));
        let (origin, zoom) = crate::view::camera_view(scene);
        Preview {
            origin,
            viewport: (vx as f32, vy as f32),
            k: VIEW_WIDTH as f32 / zoom / vw as f32,
        }
    }

    fn point(self, (x, y): (f32, f32)) -> (f32, f32) {
        (
            self.origin.0 + (x - self.viewport.0) * self.k,
            self.origin.1 + (y - self.viewport.1) * self.k,
        )
    }

    fn rect(self, r: Rect) -> [f32; 4] {
        let [x, y, w, h] = r.to_f32();
        let (wx, wy) = self.point((x, y));
        [wx, wy, w * self.k, h * self.k]
    }
}

fn fx(v: f32) -> Fx {
    Fx::from_raw((v * 256.0).round() as i32)
}

fn fx_rect([x, y, w, h]: [f32; 4]) -> Rect {
    Rect::new(fx(x), fx(y), fx(w), fx(h))
}

/// The layout as the Scene view shows it: every element's rectangle (and
/// scale) in world pixels.
pub fn world_layout(scene: &Scene, screen: (u32, u32)) -> UiLayout {
    let scene = &*preview_scene(scene);
    let p = Preview::new(scene, screen);
    let mut l = layout(scene, super::host::screen_fx(screen), &font_cells);
    for e in &mut l.elements {
        if !e.world {
            e.rect = fx_rect(p.rect(e.rect));
            e.scale = fx(e.scale.to_f32() * p.k);
        }
    }
    l
}

/// Draws the overlay canvases into the 2D Scene view, in the world, with
/// the editor camera's offset and zoom (world canvases are drawn with the
/// scene already).
pub fn draw_in_scene(
    r: &mut reign::render::Renderer,
    db: &reign::assets::AssetDb,
    scene: &Scene,
    screen: (u32, u32),
    tex: super::draw::Textures,
) {
    let scene = &*preview_scene(scene);
    if scene.iter::<Canvas>().all(|(_, c)| c.render_mode == RenderMode::World) {
        return;
    }
    let l = world_layout(scene, screen);
    for e in l.elements.iter().filter(|e| !e.world) {
        super::draw::element(r, db, scene, e, tex);
    }
}

/// The game's screen as the Scene view shows it, in world pixels: where
/// overlay canvases are, for an outline.
pub fn screen_outline(scene: &Scene, screen: (u32, u32)) -> Option<[f32; 4]> {
    let scene = &*preview_scene(scene);
    scene
        .iter::<Canvas>()
        .any(|(_, c)| c.render_mode == RenderMode::ScreenOverlay)
        .then(|| Preview::new(scene, screen).rect(Rect::px(0, 0, screen.0 as i32, screen.1 as i32)))
}

/// The topmost UI element (not a canvas) at world pixel `at`, or the
/// button, toggle or slider it's the label of.
pub fn pick(scene: &Scene, screen: (u32, u32), at: (f32, f32)) -> Option<ObjectId> {
    let scene = &*preview_scene(scene);
    let l = world_layout(scene, screen);
    let inside = |e: &&Element| {
        let [x, y, w, h] = e.rect.to_f32();
        (x..x + w).contains(&at.0) && (y..y + h).contains(&at.1)
    };
    // Overlay canvases are in front of world ones.
    let topmost = |world: bool| {
        l.elements
            .iter()
            .rev()
            .filter(|e| e.world == world && e.id != e.canvas)
            .find(inside)
            .map(|e| e.id)
    };
    let hit = topmost(false).or_else(|| topmost(true))?;
    // A button's label (which doesn't catch the pointer) picks the button,
    // as clicking it in the game would; the Hierarchy still selects it.
    if !super::layout::catches_pointer(scene, hit)
        && let Some(owner) = selectable_at(scene, hit)
    {
        return Some(owner);
    }
    Some(hit)
}

/// An element's place in the Scene view, in world pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed {
    /// x, y, w, h.
    pub rect: [f32; 4],
    /// The parent's rectangle, which the anchors are fractions of.
    pub parent: [f32; 4],
    pub anchor_min: [f32; 2],
    pub anchor_max: [f32; 2],
    pub pivot: [f32; 2],
    /// Its parent lays it out (a layout group), so moving it does nothing.
    pub in_group: bool,
}

/// Where `id` is in the Scene view, if it's a UI element.
pub fn placed(scene: &Scene, screen: (u32, u32), id: ObjectId) -> Option<Placed> {
    let scene = &*preview_scene(scene);
    let parent = scene.parent(id)?;
    canvas_of(scene, parent)?;
    let l = world_layout(scene, screen);
    let (e, p) = (l.get(id)?, l.get(parent)?);
    let rt = scene.get::<RectTransform>(id).cloned().unwrap_or_else(|| RectTransform::stretched(0));
    let v = |v: FxVec2| [v.x.to_f32(), v.y.to_f32()];
    Some(Placed {
        rect: e.rect.to_f32(),
        parent: p.rect.to_f32(),
        anchor_min: v(rt.anchor_min),
        anchor_max: v(rt.anchor_max),
        pivot: v(rt.pivot),
        in_group: in_group(scene, parent),
    })
}

fn in_group(scene: &Scene, parent: ObjectId) -> bool {
    scene.has::<HorizontalLayout>(parent)
        || scene.has::<VerticalLayout>(parent)
        || scene.has::<GridLayout>(parent)
}

/// From world pixels of the Scene view to the canvas pixels of `id`'s
/// parent's rectangle: the parent's rectangle there, and the function
/// that maps a world rectangle into the same space.
fn canvas_space(
    scene: &Scene,
    screen: (u32, u32),
    id: ObjectId,
) -> Option<(Rect, impl Fn([f32; 4]) -> Rect + use<>)> {
    let scene = &*preview_scene(scene);
    let parent = scene.parent(id)?;
    canvas_of(scene, parent)?;
    let l = layout(scene, super::host::screen_fx(screen), &font_cells);
    let p = *l.get(parent)?;
    let (world, local) = (world_layout(scene, screen).get(parent)?.rect.to_f32(), p.local.to_f32());
    // world = world0 + (local − local0) × s, the same on both axes.
    let s = if local[2] > 0.0 { world[2] / local[2] } else { p.scale.to_f32() };
    let map = move |[x, y, w, h]: [f32; 4]| {
        let s = s.max(1e-6);
        let to = |v: f32, w0: f32, l0: f32| ((v - w0) / s + l0).round();
        let (x0, y0) = (to(x, world[0], local[0]), to(y, world[1], local[1]));
        let (x1, y1) = (to(x + w, world[0], local[0]), to(y + h, world[1], local[1]));
        fx_rect([x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0)])
    };
    Some((p.local, map))
}

/// Moves or resizes `id` so it fills `rect` (world pixels), keeping its
/// anchors and pivot, snapped to whole canvas pixels. Adds a RectTransform
/// if it has none. Returns whether anything changed.
pub fn set_rect(scene: &mut Scene, screen: (u32, u32), id: ObjectId, rect: [f32; 4]) -> bool {
    let Some((area, map)) = canvas_space(scene, screen, id) else { return false };
    let rt = scene.get::<RectTransform>(id).cloned().unwrap_or_else(|| RectTransform::stretched(0));
    let mut new = unplace(&rt, area, map(rect));
    if scene.parent(id).is_some_and(|p| in_group(scene, p)) {
        // A layout group places it: only the size means anything.
        new.position = rt.position;
    }
    if new == rt && scene.has::<RectTransform>(id) {
        return false;
    }
    scene.insert(id, new);
    true
}

/// Sets `id`'s anchors (fractions of its parent), keeping it where it is.
pub fn set_anchors(
    scene: &mut Scene,
    screen: (u32, u32),
    id: ObjectId,
    min: [f32; 2],
    max: [f32; 2],
) -> bool {
    let Some((area, _)) = canvas_space(scene, screen, id) else { return false };
    let l = layout(&preview_scene(scene), super::host::screen_fx(screen), &font_cells);
    let Some(now) = l.get(id).map(|e| e.local) else { return false };
    let rt = scene.get::<RectTransform>(id).cloned().unwrap_or_else(|| RectTransform::stretched(0));
    // To 1/100 of the parent, like Unity's anchor handles in steps.
    let f = |v: f32| fx((v.clamp(0.0, 1.0) * 100.0).round() / 100.0);
    let (lo, hi) =
        ([min[0].min(max[0]), min[1].min(max[1])], [min[0].max(max[0]), min[1].max(max[1])]);
    let anchored = RectTransform {
        anchor_min: FxVec2::new(f(lo[0]), f(lo[1])),
        anchor_max: FxVec2::new(f(hi[0]), f(hi[1])),
        ..rt.clone()
    };
    let new = unplace(&anchored, area, now);
    if new == rt {
        return false;
    }
    scene.insert(id, new);
    true
}

/// GameObject → UI's items.
pub const CREATE_ITEMS: [&str; 11] = [
    "UI/Canvas",
    "UI/Screen",
    "UI/Panel",
    "UI/Image",
    "UI/Text",
    "UI/Button",
    "UI/Toggle",
    "UI/Slider",
    "UI/Horizontal Layout",
    "UI/Vertical Layout",
    "UI/Grid Layout",
];

const DARK: Rgba8 = Rgba8::rgba(24, 28, 40, 230);
const TRACK: Rgba8 = Rgba8::rgb(70, 76, 96);
const ACCENT: Rgba8 = Rgba8::rgb(110, 190, 255);
const BUTTON: Rgba8 = Rgba8::rgb(80, 140, 230);

/// Makes a GameObject → UI item under `parent`. An element goes under
/// `parent` if that's UI, else under the scene's first canvas, made if
/// there's none, as Unity does.
pub fn create(scene: &mut Scene, item: &str, parent: Option<ObjectId>) -> Option<ObjectId> {
    let kind = item.strip_prefix("UI/")?;
    if !CREATE_ITEMS.contains(&item) {
        return None;
    }
    let spawn = |scene: &mut Scene, parent: Option<ObjectId>, name: &str| match parent {
        Some(p) => scene.spawn_child(p, name),
        None => scene.spawn(name),
    };
    if kind == "Canvas" {
        let id = spawn(scene, parent, "Canvas");
        scene.insert(id, Canvas::default());
        return Some(id);
    }
    let parent = match parent.filter(|p| canvas_of(scene, *p).is_some()) {
        Some(p) => p,
        None => {
            let existing = scene
                .walk()
                .into_iter()
                .find(|&id| scene.has::<Canvas>(id) && scene.parent(id).is_none());
            match existing {
                Some(c) => c,
                None => {
                    let c = spawn(scene, None, "Canvas");
                    scene.insert(c, Canvas::default());
                    c
                }
            }
        }
    };
    if kind == "Screen" {
        // Screens belong to the canvas itself.
        let canvas = canvas_of(scene, parent).unwrap_or(parent);
        let first = screens_of(scene, canvas).is_empty();
        let id = scene.spawn_child(canvas, "Screen");
        scene.insert(id, RectTransform::stretched(0));
        scene.insert(id, UiScreen::default());
        // Only the start screen shows while editing; the game shows one
        // at a time anyway. A menu with screens is driven by keys too.
        if !first && let Some(o) = scene.object_mut(id) {
            o.active = false;
        }
        if let Some(c) = scene.get_mut::<Canvas>(canvas) {
            c.navigation = true;
        }
        return Some(id);
    }
    let id = scene.spawn_child(parent, kind);
    let rounded = |color: Rgba8| UiImage {
        sheet: crate::starter::shapes_sheet(),
        sprite: "rounded_square".to_owned(),
        color,
        slice: [8; 4],
        raycast: true,
    };
    match kind {
        "Panel" => {
            scene.insert(id, RectTransform::sized(240, 160));
            scene.insert(id, rounded(DARK));
        }
        "Image" => {
            scene.insert(id, RectTransform::sized(32, 32));
            scene.insert(id, UiImage::default());
        }
        "Text" => {
            scene.insert(id, RectTransform::sized(120, 16));
            scene.insert(id, UiText::default());
        }
        "Button" => {
            scene.insert(id, RectTransform::sized(120, 28));
            scene.insert(id, rounded(BUTTON));
            scene.insert(id, UiButton::default());
            let label = scene.spawn_child(id, "Label");
            scene.insert(label, RectTransform::stretched(0));
            scene.insert(
                label,
                UiText { text: "Button".into(), effect: TextEffect::Shadow, ..UiText::default() },
            );
        }
        "Toggle" => {
            scene.insert(id, RectTransform::sized(100, 14));
            let boxed = scene.spawn_child(id, "Box");
            let one = Fx::ONE;
            let half = Fx::from_subpx(0, 128);
            scene.insert(boxed, RectTransform::anchored(Fx::ZERO, half, 0, 0, 14, 14));
            scene.insert(boxed, UiImage { color: TRACK, ..UiImage::default() });
            let check = scene.spawn_child(boxed, "Check");
            scene.insert(check, RectTransform::stretched(3));
            scene.insert(check, UiImage { color: ACCENT, raycast: false, ..UiImage::default() });
            let label = scene.spawn_child(id, "Label");
            scene.insert(
                label,
                RectTransform {
                    anchor_min: FxVec2::new(Fx::ZERO, Fx::ZERO),
                    anchor_max: FxVec2::new(one, one),
                    pivot: FxVec2::new(half, half),
                    position: FxVec2::from_px(10, 0),
                    size: FxVec2::from_px(-20, 0),
                },
            );
            scene.insert(
                label,
                UiText { text: "Toggle".into(), align: UiAlign::Left, ..UiText::default() },
            );
            // The whole row is the toggle; its image is the box's.
            scene.insert(id, UiImage { color: Rgba8::rgba(0, 0, 0, 0), ..UiImage::default() });
            scene.insert(id, UiToggle { check: Some(check), ..UiToggle::default() });
        }
        "Slider" => {
            scene.insert(id, RectTransform::sized(120, 8));
            scene.insert(id, UiImage { color: TRACK, ..UiImage::default() });
            let fill = scene.spawn_child(id, "Fill");
            scene.insert(fill, RectTransform::stretched(0));
            scene.insert(fill, UiImage { color: ACCENT, raycast: false, ..UiImage::default() });
            let handle = scene.spawn_child(id, "Handle");
            scene.insert(
                handle,
                RectTransform { size: FxVec2::from_px(6, 6), ..RectTransform::stretched(0) },
            );
            scene.insert(handle, UiImage { raycast: false, ..UiImage::default() });
            scene.insert(
                id,
                UiSlider { fill: Some(fill), handle: Some(handle), ..UiSlider::default() },
            );
        }
        "Horizontal Layout" => {
            scene.insert(id, RectTransform::sized(200, 40));
            scene.insert(id, HorizontalLayout::default());
        }
        "Vertical Layout" => {
            scene.insert(id, RectTransform::sized(120, 160));
            scene.insert(id, VerticalLayout::default());
        }
        "Grid Layout" => {
            scene.insert(id, RectTransform::sized(160, 160));
            scene.insert(id, GridLayout::default());
        }
        _ => return None,
    }
    Some(id)
}

/// Whether the Scene view's handles work on `id`: under a canvas.
pub fn is_element(scene: &Scene, id: ObjectId) -> bool {
    scene.parent(id).and_then(|p| canvas_of(scene, p)).is_some()
}

/// The scene as the editor previews its UI: itself, or, when it has no
/// canvas but has UI elements at the top (a UI prefab in Prefab Mode),
/// a copy with those under a stand-in canvas of the default size. Object
/// ids are the scene's own, so edits found on the copy apply to it.
pub fn preview_scene(scene: &Scene) -> Cow<'_, Scene> {
    if scene.iter::<Canvas>().next().is_some() {
        return Cow::Borrowed(scene);
    }
    let orphans: Vec<ObjectId> =
        scene.roots().iter().copied().filter(|&r| scene.has::<RectTransform>(r)).collect();
    if orphans.is_empty() {
        return Cow::Borrowed(scene);
    }
    let mut copy = scene.clone();
    let canvas = copy.spawn(STAND_IN);
    copy.insert(canvas, Canvas::default());
    for o in orphans {
        copy.set_parent(o, Some(canvas), None);
    }
    Cow::Owned(copy)
}

/// The name of the stand-in canvas a UI prefab is previewed on.
pub const STAND_IN: &str = "Canvas (Prefab)";

/// The canvases the Canvas tab can show: every top-level canvas (and the
/// stand-in of a UI prefab), with its name and reference resolution.
pub fn canvases(scene: &Scene) -> Vec<(ObjectId, String, [u16; 2])> {
    let scene = &*preview_scene(scene);
    scene
        .walk()
        .into_iter()
        .filter(|&id| {
            scene.has::<Canvas>(id) && scene.parent(id).and_then(|p| canvas_of(scene, p)).is_none()
        })
        .filter_map(|id| {
            let c = scene.get::<Canvas>(id)?;
            Some((id, scene.name(id).unwrap_or("Canvas").to_owned(), c.reference))
        })
        .collect()
}

/// The top-level canvas `id` is on (or is), the stand-in's included.
pub fn top_canvas(scene: &Scene, id: ObjectId) -> Option<ObjectId> {
    let scene = &*preview_scene(scene);
    let mut found = canvas_of(scene, id)?;
    while let Some(up) = scene.parent(found).and_then(|p| canvas_of(scene, p)) {
        found = up;
    }
    Some(found)
}

/// What an element is, for the Canvas tab.
pub fn kind_of(scene: &Scene, id: ObjectId) -> &'static str {
    if scene.has::<Canvas>(id) {
        "Canvas"
    } else if scene.has::<UiScreen>(id) {
        "Screen"
    } else if scene.has::<UiButton>(id) {
        "Button"
    } else if scene.has::<UiToggle>(id) {
        "Toggle"
    } else if scene.has::<UiSlider>(id) {
        "Slider"
    } else if scene.has::<UiText>(id) {
        "Text"
    } else if scene.has::<UiImage>(id) {
        "Image"
    } else {
        "Element"
    }
}

/// One element in the design view, in pixels of its screen.
#[derive(Clone, Debug, PartialEq)]
pub struct DesignElement {
    pub id: ObjectId,
    pub parent: Option<ObjectId>,
    pub kind: &'static str,
    pub rect: [f32; 4],
    pub anchor_min: [f32; 2],
    pub anchor_max: [f32; 2],
    pub pivot: [f32; 2],
    pub in_group: bool,
    /// The screen it's on.
    pub screen: Option<ObjectId>,
}

/// The canvas `canvas` laid out on a screen `screen` pixels big with
/// `showing` the screen shown: every element, the canvas first.
pub fn design(
    scene: &Scene,
    canvas: ObjectId,
    screen: (u32, u32),
    showing: Option<ObjectId>,
) -> Vec<DesignElement> {
    let scene = &*preview_scene(scene);
    let l = design_layout(scene, canvas, super::host::screen_fx(screen), showing, &font_cells);
    let v = |v: FxVec2| [v.x.to_f32(), v.y.to_f32()];
    l.elements
        .iter()
        .map(|e| {
            let rt = scene
                .get::<RectTransform>(e.id)
                .cloned()
                .unwrap_or_else(|| RectTransform::stretched(0));
            let parent = scene.parent(e.id).filter(|_| e.id != canvas);
            DesignElement {
                id: e.id,
                parent,
                kind: kind_of(scene, e.id),
                rect: e.rect.to_f32(),
                anchor_min: v(rt.anchor_min),
                anchor_max: v(rt.anchor_max),
                pivot: v(rt.pivot),
                in_group: parent.is_some_and(|p| in_group(scene, p)),
                screen: screen_of(scene, e.id).map(|(s, _)| s),
            }
        })
        .collect()
}

/// Draws the canvas as the design view shows it, over the whole of the
/// renderer's frame (its size is the design's screen); the caller presents it.
pub fn draw_design(
    r: &mut reign::render::Renderer,
    db: &reign::assets::AssetDb,
    scene: &Scene,
    canvas: ObjectId,
    showing: Option<ObjectId>,
    tex: super::draw::Textures,
) {
    let scene = &*preview_scene(scene);
    let screen = super::host::screen_fx(r.screen_size());
    let l = design_layout(scene, canvas, screen, showing, &font_cells);
    super::draw::draw_overlay(r, db, scene, &l, tex);
}

/// The design view's canvas-pixel space for `id`'s parent: its parent's
/// rectangle in canvas pixels, and the scale (screen pixels per canvas
/// pixel).
fn design_space(
    scene: &Scene,
    canvas: ObjectId,
    screen: (u32, u32),
    showing: Option<ObjectId>,
    id: ObjectId,
) -> Option<(Rect, Rect, Fx)> {
    let preview = preview_scene(scene);
    let parent = preview.parent(id)?;
    let l = design_layout(&preview, canvas, super::host::screen_fx(screen), showing, &font_cells);
    let p = l.get(parent)?;
    let me = l.get(id)?;
    Some((p.local, me.local, p.scale))
}

/// Moves or resizes `id` in the design view to `rect` (pixels of a
/// `screen`-sized screen), keeping its anchors and pivot, snapped to
/// whole canvas pixels. Returns whether anything changed.
pub fn set_design_rect(
    scene: &mut Scene,
    canvas: ObjectId,
    screen: (u32, u32),
    showing: Option<ObjectId>,
    id: ObjectId,
    rect: [f32; 4],
) -> bool {
    let Some((area, _, scale)) = design_space(scene, canvas, screen, showing, id) else {
        return false;
    };
    let s = scale.to_f32().max(1e-6);
    let [x, y, w, h] = rect;
    let (x0, y0) = ((x / s).round(), (y / s).round());
    let (x1, y1) = (((x + w) / s).round(), ((y + h) / s).round());
    let local = Rect::new(fx(x0), fx(y0), fx((x1 - x0).max(0.0)), fx((y1 - y0).max(0.0)));
    let rt = scene.get::<RectTransform>(id).cloned().unwrap_or_else(|| RectTransform::stretched(0));
    let mut new = unplace(&rt, area, local);
    if scene.parent(id).is_some_and(|p| in_group(scene, p)) {
        new.position = rt.position;
    }
    if new == rt && scene.has::<RectTransform>(id) {
        return false;
    }
    scene.insert(id, new);
    true
}

/// Sets `id`'s anchors in the design view, keeping it where it is.
pub fn set_design_anchors(
    scene: &mut Scene,
    canvas: ObjectId,
    screen: (u32, u32),
    showing: Option<ObjectId>,
    id: ObjectId,
    min: [f32; 2],
    max: [f32; 2],
) -> bool {
    let Some((area, now, _)) = design_space(scene, canvas, screen, showing, id) else {
        return false;
    };
    let rt = scene.get::<RectTransform>(id).cloned().unwrap_or_else(|| RectTransform::stretched(0));
    let f = |v: f32| fx((v.clamp(0.0, 1.0) * 100.0).round() / 100.0);
    let (lo, hi) =
        ([min[0].min(max[0]), min[1].min(max[1])], [min[0].max(max[0]), min[1].max(max[1])]);
    let anchored = RectTransform {
        anchor_min: FxVec2::new(f(lo[0]), f(lo[1])),
        anchor_max: FxVec2::new(f(hi[0]), f(hi[1])),
        // Unity's presets move the pivot with the anchors.
        pivot: FxVec2::new(
            if lo[0] == hi[0] { f(lo[0]) } else { rt.pivot.x },
            if lo[1] == hi[1] { f(lo[1]) } else { rt.pivot.y },
        ),
        ..rt.clone()
    };
    let new = unplace(&anchored, area, now);
    if new == rt {
        return false;
    }
    scene.insert(id, new);
    true
}

/// Where a button leads, for the flow view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FlowTarget {
    None,
    Screen(ObjectId),
    Back,
    Scene(Guid),
    Quit,
}

/// Every button on `canvas` and where it leads, in hierarchy order, with
/// the screen it's on.
pub fn flow_links(
    scene: &Scene,
    canvas: ObjectId,
) -> Vec<(ObjectId, Option<ObjectId>, FlowTarget)> {
    let scene = &*preview_scene(scene);
    let mut out = Vec::new();
    let mut stack = vec![canvas];
    while let Some(at) = stack.pop() {
        if let Some(b) = scene.get::<UiButton>(at) {
            let target = match b.action {
                ButtonAction::None => FlowTarget::None,
                ButtonAction::OpenScreen => b.screen.map_or(FlowTarget::None, FlowTarget::Screen),
                ButtonAction::Back => FlowTarget::Back,
                ButtonAction::LoadScene if !b.scene.is_none() => FlowTarget::Scene(b.scene.guid),
                ButtonAction::LoadScene => FlowTarget::None,
                ButtonAction::Quit => FlowTarget::Quit,
            };
            out.push((at, screen_of(scene, at).map(|(s, _)| s), target));
        }
        stack.extend(scene.children(at).iter().rev());
    }
    out
}

/// Sets a button's action from the flow view. Returns whether it changed.
pub fn set_flow(scene: &mut Scene, button: ObjectId, target: FlowTarget) -> bool {
    let Some(b) = scene.get::<UiButton>(button) else { return false };
    let mut new = b.clone();
    new.action = match target {
        FlowTarget::None => ButtonAction::None,
        FlowTarget::Screen(_) => ButtonAction::OpenScreen,
        FlowTarget::Back => ButtonAction::Back,
        FlowTarget::Scene(_) => ButtonAction::LoadScene,
        FlowTarget::Quit => ButtonAction::Quit,
    };
    if let FlowTarget::Screen(s) = target {
        new.screen = Some(s);
    }
    if let FlowTarget::Scene(g) = target {
        new.scene = Handle::new(g);
    }
    if new == *b {
        return false;
    }
    scene.insert(button, new);
    true
}

/// Makes `screen` its canvas's start screen; it's then the one active
/// while editing, as the game starts. Returns whether anything changed.
pub fn set_start_screen(scene: &mut Scene, screen: ObjectId) -> bool {
    let Some((screen, canvas)) = screen_of(scene, screen) else { return false };
    let mut changed = false;
    if let Some(c) = scene.get::<Canvas>(canvas).filter(|c| c.start_screen != Some(screen)) {
        let c = Canvas { start_screen: Some(screen), ..c.clone() };
        scene.insert(canvas, c);
        changed = true;
    }
    for s in screens_of(scene, canvas) {
        let on = s == screen;
        if scene.object(s).is_some_and(|o| o.active != on)
            && let Some(o) = scene.object_mut(s)
        {
            o.active = on;
            changed = true;
        }
    }
    changed
}
