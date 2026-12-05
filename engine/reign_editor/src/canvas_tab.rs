//! The Canvas tab: a game's Canvas UI laid out and wired up.
//!
//! - **Design** shows one canvas at a chosen resolution (its reference, the
//!   game window, 16:9 or 4:3), drawn by the game's renderer into a frame
//!   of its own (`Session::draw_canvas_design` in `shell.rs`). The rect
//!   tool works on it as in the Scene view, snapping to the parent's edges
//!   and centre (Alt drags freely); Add makes panels, text, images,
//!   buttons, sliders and toggles; Anchors has Unity's sixteen presets.
//! - **Flow** shows each screen (a child of the canvas with a `UiScreen`)
//!   as a box listing its buttons, with an arrow from each button to the
//!   screen or scene it opens. Drag from a button's dot to a box to wire
//!   it; right-click a button for Back, Quit or a scene; right-click a
//!   screen to make it the start screen.
//!
//! The app knows the components; this only asks it (`EditorApp::ui_*`).
//! Every change is a scene edit, in the scene's undo history.

use egui::{Color32, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};
use reign_assets::{AssetDb, AssetKind, Guid};
use reign_scene::ObjectId;

use crate::EditorApp;
use crate::rect_tool::{self, Mapping, RectDrag, RectHost, UiRect};

/// A canvas the tab can show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiCanvas {
    pub id: ObjectId,
    pub name: String,
    /// The resolution it's designed at, in pixels.
    pub reference: (u32, u32),
}

/// One element as the design view lays it out, in pixels of its screen.
#[derive(Clone, Debug, PartialEq)]
pub struct UiDesignElement {
    pub id: ObjectId,
    pub parent: Option<ObjectId>,
    pub name: String,
    /// "Canvas", "Screen", "Button", "Text", ...
    pub kind: String,
    /// x, y, w, h.
    pub rect: [f32; 4],
    pub anchor_min: [f32; 2],
    pub anchor_max: [f32; 2],
    pub pivot: [f32; 2],
    /// A layout group places it.
    pub in_group: bool,
    /// The screen it's on.
    pub screen: Option<ObjectId>,
}

/// Where a button leads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiFlowTarget {
    None,
    Screen(ObjectId),
    Back,
    Scene(Guid),
    Quit,
}

/// A button and where it leads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiFlowLink {
    pub button: ObjectId,
    pub name: String,
    /// The screen it's on.
    pub screen: Option<ObjectId>,
    pub target: UiFlowTarget,
}

/// The screen the design view lays the canvas out on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Resolution {
    /// The canvas's own reference resolution.
    #[default]
    Reference,
    /// The game's window from Project Settings.
    Window,
    /// 1920×1080.
    Wide,
    /// 1024×768.
    Standard,
}

pub(crate) const RESOLUTIONS: [Resolution; 4] =
    [Resolution::Reference, Resolution::Window, Resolution::Wide, Resolution::Standard];

/// The biggest frame the design view draws, per side.
const MAX_SIDE: u32 = 3840;

impl Resolution {
    /// Its size in pixels.
    pub(crate) fn size(self, reference: (u32, u32), window: Option<(u32, u32)>) -> (u32, u32) {
        let (w, h) = match (self, window) {
            (Resolution::Reference, _) | (Resolution::Window, None) => reference,
            (Resolution::Window, Some(size)) => size,
            (Resolution::Wide, _) => (1920, 1080),
            (Resolution::Standard, _) => (1024, 768),
        };
        (w.clamp(16, MAX_SIDE), h.clamp(16, MAX_SIDE))
    }

    pub(crate) fn label(self, reference: (u32, u32), window: Option<(u32, u32)>) -> String {
        let (w, h) = self.size(reference, window);
        match self {
            Resolution::Reference => format!("Reference ({w}×{h})"),
            Resolution::Window => format!("Game window ({w}×{h})"),
            Resolution::Wide => format!("16:9 ({w}×{h})"),
            Resolution::Standard => format!("4:3 ({w}×{h})"),
        }
    }
}

/// What the tab asks the session to draw: the canvas, its screen shown,
/// and the frame's size.
pub(crate) type Wanted = (ObjectId, Option<ObjectId>, (u32, u32));

/// The tab's state between frames.
#[derive(Default)]
pub(crate) struct CanvasTab {
    pub canvas: Option<ObjectId>,
    /// The screen the design view shows.
    pub showing: Option<ObjectId>,
    pub flow: bool,
    pub resolution: Resolution,
    /// What to draw for the next frame, set while the design view shows.
    pub wanted: Option<Wanted>,
    /// What was drawn, and the texture it's in.
    pub drawn: Option<(Wanted, egui::TextureId)>,
    /// The app can't draw the design: outlines only.
    pub unsupported: bool,
    drag: Option<RectDrag>,
    flow_view: FlowView,
}

/// The flow view's boxes moved by hand and what's being dragged.
#[derive(Default)]
struct FlowView {
    /// Where boxes were dragged to, from the view's top-left.
    placed: Vec<(BoxKey, Vec2)>,
    moving: Option<(BoxKey, Vec2)>,
    /// A wire being drawn from this button.
    wiring: Option<ObjectId>,
}

/// What a flow box stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BoxKey {
    Screen(ObjectId),
    Scene(Guid),
}

impl CanvasTab {
    /// Shows `canvas` (and, if given, `screen` on it) in design.
    pub(crate) fn show(&mut self, canvas: ObjectId, screen: Option<ObjectId>) {
        if self.canvas != Some(canvas) {
            self.drag = None;
            self.flow_view = FlowView::default();
        }
        self.canvas = Some(canvas);
        if screen.is_some() {
            self.showing = screen;
        }
    }
}

/// The tab. Returns the undo label of a change it made to the scene.
pub(crate) fn ui<A: EditorApp>(
    ui: &mut Ui,
    app: &mut A,
    tab: &mut CanvasTab,
    selected: &mut Option<ObjectId>,
    window: Option<(u32, u32)>,
    assets: Option<&AssetDb>,
) -> Option<String> {
    tab.wanted = None;
    let canvases = app.ui_canvases();
    if canvases.is_empty() {
        let mut label = None;
        ui.vertical_centered(|ui| {
            ui.add_space(24.0);
            ui.weak("No canvas in this scene.");
            if ui.button("Add Canvas").clicked()
                && let Some(id) = app.create("UI/Canvas", None, (0, 0))
            {
                *selected = Some(id);
                label = Some("Create Canvas".to_owned());
            }
        });
        return label;
    }
    // Follow the selection to its canvas, and to its screen.
    if let Some(c) = selected.and_then(|s| app.ui_canvas_of(s))
        && canvases.iter().any(|x| x.id == c)
    {
        tab.show(c, None);
    }
    if !tab.canvas.is_some_and(|c| canvases.iter().any(|x| x.id == c)) {
        tab.show(canvases[0].id, None);
    }
    let canvas = canvases.iter().find(|c| Some(c.id) == tab.canvas).expect("chosen").clone();
    let (screens, start) = app.ui_screens(canvas.id);
    if let Some(s) = selected.and_then(|s| screen_above(app, s, &screens)) {
        tab.showing = Some(s);
    }
    if !tab.showing.is_some_and(|s| screens.contains(&s)) {
        tab.showing = start.or_else(|| screens.first().copied());
    }

    let mut label = None;
    ui.horizontal_wrapped(|ui| {
        egui::ComboBox::from_id_salt("canvas tab canvas").selected_text(&canvas.name).show_ui(
            ui,
            |ui| {
                for c in &canvases {
                    if ui.selectable_label(c.id == canvas.id, &c.name).clicked() {
                        tab.show(c.id, None);
                    }
                }
            },
        );
        ui.separator();
        ui.selectable_value(&mut tab.flow, false, "Design");
        ui.selectable_value(&mut tab.flow, true, "Flow")
            .on_hover_text("Screens and the buttons that lead between them");
        ui.separator();
        if !screens.is_empty() {
            let name = |id: ObjectId| {
                let n = object_name(app, id);
                if Some(id) == start { format!("★ {n}") } else { n }
            };
            egui::ComboBox::from_id_salt("canvas tab screen")
                .selected_text(tab.showing.map(name).unwrap_or_default())
                .show_ui(ui, |ui| {
                    for &s in &screens {
                        if ui.selectable_label(tab.showing == Some(s), name(s)).clicked() {
                            tab.showing = Some(s);
                            *selected = Some(s);
                        }
                    }
                });
            if let Some(s) = tab.showing
                && Some(s) != start
                && ui.button("Set Start").on_hover_text("The game opens on this screen").clicked()
                && app.set_ui_start_screen(s)
            {
                label = Some("Start screen".to_owned());
            }
        }
        if ui.button("+ Screen").on_hover_text("A screen shown one at a time").clicked()
            && let Some(id) = app.create("UI/Screen", Some(canvas.id), (0, 0))
        {
            tab.showing = Some(id);
            *selected = Some(id);
            label = Some("Create screen".to_owned());
        }
        if tab.flow {
            return;
        }
        ui.separator();
        egui::ComboBox::from_id_salt("canvas tab resolution")
            .selected_text(tab.resolution.label(canvas.reference, window))
            .show_ui(ui, |ui| {
                for r in RESOLUTIONS {
                    let text = r.label(canvas.reference, window);
                    ui.selectable_value(&mut tab.resolution, r, text);
                }
            });
        ui.menu_button("Add", |ui| {
            for kind in ["Panel", "Text", "Image", "Button", "Slider", "Toggle"] {
                if ui.button(kind).clicked() {
                    let parent = add_parent(app, &canvas, *selected, tab.showing);
                    if let Some(id) = app.create(&format!("UI/{kind}"), parent, (0, 0)) {
                        *selected = Some(id);
                        label = Some(format!("Create {kind}"));
                    }
                    ui.close();
                }
            }
        });
        let size = tab.resolution.size(canvas.reference, window);
        let element = selected.filter(|&s| s != canvas.id);
        ui.add_enabled_ui(element.is_some(), |ui| {
            ui.menu_button("Anchors", |ui| {
                if let (Some(id), Some((min, max, _, _))) = (element, rect_tool::preset_grid(ui))
                    && app.set_ui_design_anchors(canvas.id, size, tab.showing, id, (min, max))
                {
                    label = Some("Anchor preset".to_owned());
                }
            })
            .response
            .on_hover_text("Pin the selected element to a corner, an edge or the centre");
        });
    });
    ui.separator();
    let changed = if tab.flow {
        flow_ui(ui, app, tab, &canvas, &screens, start, selected, assets)
    } else {
        design_ui(ui, app, tab, &canvas, selected, window)
    };
    label.or(changed)
}

/// The object's name in the scene, or a stand-in's.
fn object_name<A: EditorApp>(app: &A, id: ObjectId) -> String {
    app.scene().and_then(|s| s.name(id).map(str::to_owned)).unwrap_or_else(|| "Canvas".into())
}

/// The screen of `screens` at or above `id`.
fn screen_above<A: EditorApp>(app: &A, id: ObjectId, screens: &[ObjectId]) -> Option<ObjectId> {
    let scene = app.scene()?;
    let mut at = Some(id);
    while let Some(o) = at {
        if screens.contains(&o) {
            return Some(o);
        }
        at = scene.parent(o);
    }
    None
}

/// Where Add puts a new element: in the selection if it's on this canvas,
/// else on the screen shown, else on the canvas (a UI prefab's stand-in
/// canvas isn't in the scene: its root is).
fn add_parent<A: EditorApp>(
    app: &A,
    canvas: &UiCanvas,
    selected: Option<ObjectId>,
    showing: Option<ObjectId>,
) -> Option<ObjectId> {
    let scene = app.scene()?;
    let on_canvas = selected.filter(|&s| app.ui_canvas_of(s) == Some(canvas.id));
    let chosen = on_canvas.or(showing).unwrap_or(canvas.id);
    if scene.contains(chosen) { Some(chosen) } else { scene.roots().first().copied() }
}

/// The design view's units (pixels of the chosen screen) on the tab.
struct DesignMap {
    image: Rect,
    /// Points per pixel.
    k: f32,
}

impl Mapping for DesignMap {
    fn to_screen(&self, (x, y): (f32, f32)) -> Pos2 {
        self.image.min + vec2(x, y) * self.k
    }
    fn to_world(&self, p: Pos2) -> (f32, f32) {
        let v = (p - self.image.min) / self.k.max(1e-6);
        (v.x, v.y)
    }
    fn clip(&self) -> Rect {
        self.image
    }
}

/// The design view's elements, for the rect tool.
struct DesignHost<'a, A> {
    app: &'a mut A,
    canvas: ObjectId,
    size: (u32, u32),
    showing: Option<ObjectId>,
    elements: Vec<UiDesignElement>,
}

impl<A: EditorApp> DesignHost<'_, A> {
    fn refresh(&mut self) {
        self.elements = self.app.ui_design(self.canvas, self.size, self.showing);
    }

    fn get(&self, id: ObjectId) -> Option<&UiDesignElement> {
        self.elements.iter().find(|e| e.id == id)
    }
}

impl<A: EditorApp> RectHost for DesignHost<'_, A> {
    fn pick(&self, (x, y): (f32, f32)) -> Option<ObjectId> {
        let inside = |e: &&UiDesignElement| {
            let [ex, ey, w, h] = e.rect;
            (ex..ex + w).contains(&x) && (ey..ey + h).contains(&y)
        };
        let hit = self
            .elements
            .iter()
            .rev()
            .filter(|e| e.id != self.canvas && e.kind != "Screen")
            .find(inside)
            .or_else(|| self.elements.iter().rev().filter(|e| e.kind == "Screen").find(inside))?;
        // A button's or toggle's label picks the control, as a click on it
        // in the game would.
        let owner = hit.parent.and_then(|p| self.get(p));
        match owner {
            Some(o) if hit.kind == "Text" && matches!(o.kind.as_str(), "Button" | "Toggle") => {
                Some(o.id)
            }
            _ => Some(hit.id),
        }
    }

    fn rect(&self, id: ObjectId) -> Option<UiRect> {
        let e = self.get(id).filter(|e| e.id != self.canvas)?;
        let parent = e.parent.and_then(|p| self.get(p))?;
        Some(UiRect {
            rect: e.rect,
            parent: parent.rect,
            anchor_min: e.anchor_min,
            anchor_max: e.anchor_max,
            pivot: e.pivot,
            in_group: e.in_group,
        })
    }

    fn set_rect(&mut self, id: ObjectId, rect: [f32; 4]) -> bool {
        let changed = self.app.set_ui_design_rect(self.canvas, self.size, self.showing, id, rect);
        if changed {
            self.refresh();
        }
        changed
    }

    fn set_anchors(&mut self, id: ObjectId, min: [f32; 2], max: [f32; 2]) -> bool {
        let changed =
            self.app.set_ui_design_anchors(self.canvas, self.size, self.showing, id, (min, max));
        if changed {
            self.refresh();
        }
        changed
    }

    fn snaps(&self) -> bool {
        true
    }
}

fn design_ui<A: EditorApp>(
    ui: &mut Ui,
    app: &mut A,
    tab: &mut CanvasTab,
    canvas: &UiCanvas,
    selected: &mut Option<ObjectId>,
    window: Option<(u32, u32)>,
) -> Option<String> {
    let size = tab.resolution.size(canvas.reference, window);
    let wanted = (canvas.id, tab.showing, size);
    tab.wanted = Some(wanted);
    let (response, painter) = ui.allocate_painter(ui.available_size(), Sense::click_and_drag());
    let area = response.rect;
    painter.rect_filled(area, 0.0, Color32::from_gray(28));
    let k = (area.width() / size.0 as f32).min(area.height() / size.1 as f32).max(0.01);
    let image = Rect::from_center_size(area.center(), vec2(size.0 as f32, size.1 as f32) * k);
    let map = DesignMap { image, k };
    // A checkerboard shows through where the UI is see-through.
    checker(&painter, image);
    match tab.drawn {
        Some((drawn, texture)) if drawn == wanted && !tab.unsupported => {
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            painter.image(texture, image, uv, Color32::WHITE);
        }
        _ => {}
    }
    let elements = app.ui_design(canvas.id, size, tab.showing);
    let mut host = DesignHost { app, canvas: canvas.id, size, showing: tab.showing, elements };
    if tab.unsupported || tab.drawn.is_none_or(|(d, _)| d != wanted) {
        // Nothing drawn yet: each element's outline.
        for e in host.elements.iter().filter(|e| e.id != canvas.id) {
            let [x, y, w, h] = e.rect;
            let r = Rect::from_min_max(map.to_screen((x, y)), map.to_screen((x + w, y + h)));
            painter.rect_stroke(
                r,
                0.0,
                Stroke::new(1.0, Color32::from_gray(120)),
                StrokeKind::Inside,
            );
        }
    }
    painter.rect_stroke(image, 0.0, Stroke::new(1.0, Color32::from_gray(90)), StrokeKind::Outside);
    let mut label = None;
    if let Some(true) = rect_tool::interact(&response, &map, &mut host, selected, &mut tab.drag) {
        label = Some("Move UI".to_owned());
    }
    if response.clicked()
        && let Some(p) = response.interact_pointer_pos()
        && host.pick(map.to_world(p)).is_none()
    {
        *selected = Some(canvas.id);
    }
    let hover = response.hover_pos();
    rect_tool::draw(&painter, &map, &host, *selected, hover, tab.drag.as_ref());
    painter.text(
        area.left_bottom() + vec2(6.0, -4.0),
        egui::Align2::LEFT_BOTTOM,
        "Drag to move · edges resize · triangles re-anchor · Alt: no snapping",
        egui::FontId::proportional(11.0),
        Color32::from_white_alpha(110),
    );
    label
}

/// Grey squares under the design, for what's transparent.
fn checker(painter: &egui::Painter, r: Rect) {
    painter.rect_filled(r, 0.0, Color32::from_gray(52));
    let cell = 16.0;
    let (cols, rows) = ((r.width() / cell).ceil() as i32, (r.height() / cell).ceil() as i32);
    if cols * rows > 20_000 {
        return;
    }
    for y in 0..rows {
        for x in (y % 2..cols).step_by(2) {
            let min = r.min + vec2(x as f32, y as f32) * cell;
            let c = Rect::from_min_max(min, (min + vec2(cell, cell)).min(r.max));
            painter.rect_filled(c, 0.0, Color32::from_gray(62));
        }
    }
}

const BOX_W: f32 = 190.0;
const ROW_H: f32 = 20.0;
const HEAD_H: f32 = 24.0;
const WIRE: Color32 = Color32::from_rgb(110, 190, 255);

/// A box of the flow view.
struct FlowBox {
    key: BoxKey,
    title: String,
    start: bool,
    /// Buttons on it: id, name, where it leads.
    rows: Vec<(ObjectId, String, UiFlowTarget)>,
    rect: Rect,
}

#[allow(clippy::too_many_arguments)]
fn flow_ui<A: EditorApp>(
    ui: &mut Ui,
    app: &mut A,
    tab: &mut CanvasTab,
    canvas: &UiCanvas,
    screens: &[ObjectId],
    start: Option<ObjectId>,
    selected: &mut Option<ObjectId>,
    assets: Option<&AssetDb>,
) -> Option<String> {
    let links = app.ui_flow(canvas.id);
    let scene_name = |g: Guid| {
        assets.and_then(|db| db.path(g)).map_or_else(|| g.to_string(), |p| file_label(&p))
    };
    let (response, painter) = ui.allocate_painter(ui.available_size(), Sense::click_and_drag());
    let area = response.rect;
    painter.rect_filled(area, 0.0, Color32::from_gray(26));
    // Screens (or the canvas alone), then the scenes buttons load.
    let mut keys: Vec<(BoxKey, String, bool)> = if screens.is_empty() {
        vec![(BoxKey::Screen(canvas.id), canvas.name.clone(), true)]
    } else {
        screens
            .iter()
            .map(|&s| (BoxKey::Screen(s), object_name(app, s), Some(s) == start))
            .collect()
    };
    for l in &links {
        if let UiFlowTarget::Scene(g) = l.target
            && !keys.iter().any(|(k, ..)| *k == BoxKey::Scene(g))
        {
            keys.push((BoxKey::Scene(g), format!("Scene: {}", scene_name(g)), false));
        }
    }
    let columns = (keys.len() as f32).sqrt().ceil().max(1.0) as usize;
    let mut boxes: Vec<FlowBox> = Vec::new();
    for (i, (key, title, is_start)) in keys.into_iter().enumerate() {
        let rows: Vec<_> = match key {
            BoxKey::Screen(s) => links
                .iter()
                .filter(|l| l.screen == Some(s) || (screens.is_empty() && l.screen.is_none()))
                .map(|l| (l.button, l.name.clone(), l.target))
                .collect(),
            BoxKey::Scene(_) => Vec::new(),
        };
        let h = HEAD_H + ROW_H * rows.len() as f32 + 6.0;
        let auto =
            vec2(24.0 + (i % columns) as f32 * (BOX_W + 90.0), 40.0 + (i / columns) as f32 * 170.0);
        let offset = match tab.flow_view.moving {
            Some((k, at)) if k == key => at,
            _ => tab.flow_view.placed.iter().find(|(k, _)| *k == key).map_or(auto, |(_, v)| *v),
        };
        let rect = Rect::from_min_size(area.min + offset, vec2(BOX_W, h));
        boxes.push(FlowBox { key, title, start: is_start, rows, rect });
    }
    let row_rect = |b: &FlowBox, i: usize| {
        Rect::from_min_size(b.rect.min + vec2(0.0, HEAD_H + ROW_H * i as f32), vec2(BOX_W, ROW_H))
    };
    let port = |b: &FlowBox, i: usize| row_rect(b, i).right_center() + vec2(-8.0, 0.0);
    let box_at = |p: Pos2| boxes.iter().rev().find(|b| b.rect.contains(p)).map(|b| b.key);

    // Wires under the boxes.
    for b in &boxes {
        for (i, (_, _, target)) in b.rows.iter().enumerate() {
            let to = match *target {
                UiFlowTarget::Screen(s) => boxes.iter().find(|x| x.key == BoxKey::Screen(s)),
                UiFlowTarget::Scene(g) => boxes.iter().find(|x| x.key == BoxKey::Scene(g)),
                _ => None,
            };
            if let Some(to) = to {
                wire(&painter, port(b, i), to.rect.left_center(), WIRE);
            }
        }
    }

    let pointer = response.interact_pointer_pos().or(response.hover_pos());
    let mut label = None;
    // Starting a drag: a button's dot wires, a box's title moves it.
    if response.drag_started_by(egui::PointerButton::Primary)
        && let Some(p) = ui.input(|i| i.pointer.press_origin())
    {
        'found: for b in &boxes {
            for (i, (id, ..)) in b.rows.iter().enumerate() {
                if port(b, i).distance(p) <= 9.0 {
                    tab.flow_view.wiring = Some(*id);
                    *selected = Some(*id);
                    break 'found;
                }
            }
            if b.rect.contains(p) {
                tab.flow_view.moving = Some((b.key, b.rect.min - area.min));
                break;
            }
        }
    }
    if response.dragged() {
        let d = response.drag_delta();
        if let Some((_, at)) = &mut tab.flow_view.moving {
            *at += d;
        }
    }
    if let (Some(button), Some(p)) = (tab.flow_view.wiring, pointer) {
        let from = boxes
            .iter()
            .find_map(|b| b.rows.iter().position(|r| r.0 == button).map(|i| port(b, i)));
        if let Some(from) = from {
            wire(&painter, from, p, Color32::from_rgb(255, 200, 90));
        }
    }
    if response.drag_stopped() {
        if let Some((key, at)) = tab.flow_view.moving.take() {
            tab.flow_view.placed.retain(|(k, _)| *k != key);
            tab.flow_view.placed.push((key, at));
        }
        if let Some(button) = tab.flow_view.wiring.take() {
            let target = pointer.and_then(box_at).map(|k| match k {
                BoxKey::Screen(s) if s == canvas.id => UiFlowTarget::None,
                BoxKey::Screen(s) => UiFlowTarget::Screen(s),
                BoxKey::Scene(g) => UiFlowTarget::Scene(g),
            });
            if let Some(t) = target
                && app.set_ui_flow(button, t)
            {
                label = Some("Wire button".to_owned());
            }
        }
    }
    // Clicks: a row selects its button, a box its screen; double-click
    // shows it in design.
    let hovered_row = pointer.and_then(|p| {
        boxes.iter().find_map(|b| {
            (0..b.rows.len()).find(|&i| row_rect(b, i).contains(p)).map(|i| b.rows[i].0)
        })
    });
    let hovered_box = pointer.and_then(box_at);
    if response.clicked() {
        match (hovered_row, hovered_box) {
            (Some(button), _) => *selected = Some(button),
            (None, Some(BoxKey::Screen(s))) => *selected = Some(s),
            _ => {}
        }
    }
    if response.double_clicked()
        && let Some(BoxKey::Screen(s)) = hovered_box
    {
        tab.showing = (s != canvas.id).then_some(s);
        tab.flow = false;
    }
    if response.secondary_clicked() {
        ui.memory_mut(|m| {
            m.data.insert_temp(egui::Id::new("flow menu"), (hovered_row, hovered_box))
        });
    }
    let menu_for: (Option<ObjectId>, Option<BoxKey>) =
        ui.memory(|m| m.data.get_temp(egui::Id::new("flow menu"))).unwrap_or((None, None));
    response.context_menu(|ui| {
        if let Some(button) = menu_for.0 {
            ui.label(egui::RichText::new(object_name(app, button)).strong());
            let names: Vec<(ObjectId, String)> =
                screens.iter().map(|&s| (s, object_name(app, s))).collect();
            let mut set = |t| {
                if app.set_ui_flow(button, t) {
                    label = Some("Button action".to_owned());
                }
            };
            ui.menu_button("Open Screen", |ui| {
                for (s, name) in &names {
                    if ui.button(name).clicked() {
                        set(UiFlowTarget::Screen(*s));
                        ui.close();
                    }
                }
            });
            if ui.button("Back").clicked() {
                set(UiFlowTarget::Back);
                ui.close();
            }
            ui.menu_button("Load Scene", |ui| {
                let scenes: Vec<_> = assets
                    .map(|db| {
                        db.assets().into_iter().filter(|a| a.kind == AssetKind::Scene).collect()
                    })
                    .unwrap_or_default();
                if scenes.is_empty() {
                    ui.weak("No scenes in the project");
                }
                for a in scenes {
                    if ui.button(&a.path).clicked() {
                        set(UiFlowTarget::Scene(a.guid));
                        ui.close();
                    }
                }
            });
            if ui.button("Quit").clicked() {
                set(UiFlowTarget::Quit);
                ui.close();
            }
            if ui.button("Nothing (message only)").clicked() {
                set(UiFlowTarget::None);
                ui.close();
            }
        } else if let Some(BoxKey::Screen(s)) = menu_for.1.filter(|_| !screens.is_empty()) {
            if ui.button("Set as Start Screen").clicked() {
                if app.set_ui_start_screen(s) {
                    label = Some("Start screen".to_owned());
                }
                ui.close();
            }
            if ui.button("Show in Design").clicked() {
                tab.showing = Some(s);
                tab.flow = false;
                ui.close();
            }
        } else {
            ui.weak("Right-click a button or a screen");
        }
    });

    // The boxes.
    for b in &boxes {
        let is_screen = matches!(b.key, BoxKey::Screen(_));
        let sel = matches!(b.key, BoxKey::Screen(s) if Some(s) == *selected);
        let fill = if is_screen { Color32::from_gray(48) } else { Color32::from_rgb(52, 46, 70) };
        painter.rect_filled(b.rect, 4.0, fill);
        let edge = if sel { WIRE } else { Color32::from_gray(90) };
        painter.rect_stroke(
            b.rect,
            4.0,
            Stroke::new(if sel { 2.0 } else { 1.0 }, edge),
            StrokeKind::Inside,
        );
        let head = Rect::from_min_size(b.rect.min, vec2(BOX_W, HEAD_H));
        painter.rect_filled(
            head.shrink(1.0),
            3.0,
            Color32::from_gray(if is_screen { 62 } else { 58 }),
        );
        let title = if b.start { format!("★ {}", b.title) } else { b.title.clone() };
        painter.text(
            head.left_center() + vec2(8.0, 0.0),
            egui::Align2::LEFT_CENTER,
            title,
            egui::FontId::proportional(13.0),
            Color32::WHITE,
        );
        for (i, (id, name, target)) in b.rows.iter().enumerate() {
            let r = row_rect(b, i);
            if Some(*id) == *selected || hovered_row == Some(*id) {
                painter.rect_filled(r.shrink(1.0), 2.0, Color32::from_gray(70));
            }
            painter.text(
                r.left_center() + vec2(10.0, 0.0),
                egui::Align2::LEFT_CENTER,
                format!("▣ {name}"),
                egui::FontId::proportional(12.0),
                Color32::from_gray(220),
            );
            let tag = match target {
                UiFlowTarget::Back => Some("↩ Back"),
                UiFlowTarget::Quit => Some("⏻ Quit"),
                _ => None,
            };
            if let Some(tag) = tag {
                painter.text(
                    r.right_center() + vec2(-18.0, 0.0),
                    egui::Align2::RIGHT_CENTER,
                    tag,
                    egui::FontId::proportional(11.0),
                    Color32::from_rgb(255, 200, 120),
                );
            }
            let wired = matches!(target, UiFlowTarget::Screen(_) | UiFlowTarget::Scene(_));
            let dot = port(b, i);
            painter.circle(
                dot,
                4.0,
                if wired { WIRE } else { Color32::from_gray(40) },
                Stroke::new(1.0, WIRE),
            );
        }
    }
    if screens.is_empty() {
        painter.text(
            area.left_top() + vec2(10.0, 10.0),
            egui::Align2::LEFT_TOP,
            "No screens yet: + Screen adds one. Buttons can still Load Scene, Back or Quit.",
            egui::FontId::proportional(12.0),
            Color32::from_white_alpha(140),
        );
    } else {
        painter.text(
            area.left_top() + vec2(10.0, 10.0),
            egui::Align2::LEFT_TOP,
            "Drag from a button's dot to a screen · right-click a button or screen · double-click a screen to design it",
            egui::FontId::proportional(12.0),
            Color32::from_white_alpha(140),
        );
    }
    label
}

/// A curved arrow from `a` to `b`.
fn wire(painter: &egui::Painter, a: Pos2, b: Pos2, color: Color32) {
    let reach = ((b.x - a.x).abs() / 2.0).max(40.0);
    let points = [a, a + vec2(reach, 0.0), b - vec2(reach, 0.0), b];
    painter.add(egui::epaint::CubicBezierShape::from_points_stroke(
        points,
        false,
        Color32::TRANSPARENT,
        Stroke::new(2.0, color),
    ));
    let head = [b, b + vec2(-8.0, -4.0), b + vec2(-8.0, 4.0)];
    painter.add(egui::Shape::convex_polygon(head.to_vec(), color, Stroke::NONE));
}

/// A path's file name without its folders or the `.scene.ron`.
fn file_label(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.strip_suffix(".scene.ron").unwrap_or(name).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolutions_follow_the_reference_and_the_window() {
        let reference = (640, 360);
        assert_eq!(Resolution::Reference.size(reference, Some((1280, 720))), (640, 360));
        assert_eq!(Resolution::Window.size(reference, Some((1280, 720))), (1280, 720));
        assert_eq!(Resolution::Window.size(reference, None), (640, 360));
        assert_eq!(Resolution::Wide.size(reference, None), (1920, 1080));
        assert_eq!(Resolution::Standard.label(reference, None), "4:3 (1024×768)");
        assert_eq!(Resolution::Reference.size((0, 99_999), None), (16, MAX_SIDE));
    }

    #[test]
    fn design_points_map_both_ways() {
        let map =
            DesignMap { image: Rect::from_min_size(pos2(10.0, 20.0), vec2(320.0, 180.0)), k: 0.5 };
        assert_eq!(map.to_screen((640.0, 360.0)), pos2(330.0, 200.0));
        assert_eq!(map.to_world(pos2(170.0, 110.0)), (320.0, 180.0));
        assert_eq!(map.points_per_unit(), 0.5);
    }

    #[test]
    fn scene_labels_drop_folders_and_suffix() {
        assert_eq!(file_label("scenes/level2.scene.ron"), "level2");
        assert_eq!(file_label("x"), "x");
    }
}
