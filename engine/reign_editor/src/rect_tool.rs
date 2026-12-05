//! The 2D Scene view's rect tool for UI elements, like Unity's: click an
//! element to select it, drag it to move it, drag its edges and corners to
//! resize it, and drag its anchor markers (the four triangles) to pin its
//! corners elsewhere in its parent. The app says where elements are and
//! writes the changes ([`EditorApp::ui_rect`] and friends), so this knows
//! nothing about components. The Inspector's anchor presets are here too.
//!
//! The Canvas tab's design view uses the same tool through [`RectHost`]
//! and [`Mapping`], with snapping to the parent's edges and centre.

use egui::{Color32, Pos2, Rect, Response, Stroke, StrokeKind, Ui, vec2};
use reign_core::{Fx, FxVec2};
use reign_scene::ObjectId;
use reign_scene::reflect::{Mut, Reflect};

use crate::EditorApp;
use crate::gizmo::ViewMap;

/// Where a UI element is in the 2D Scene view, in world pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiRect {
    /// x, y, w, h.
    pub rect: [f32; 4],
    /// Its parent's rectangle: what the anchors are fractions of.
    pub parent: [f32; 4],
    pub anchor_min: [f32; 2],
    pub anchor_max: [f32; 2],
    /// The point of the element its position places, as a fraction of it.
    pub pivot: [f32; 2],
    /// A layout group places it: moving does nothing, resizing sets its
    /// preferred size.
    pub in_group: bool,
}

impl UiRect {
    /// The anchors' corner `(cx, cy)` (0 for min, 1 for max) in world
    /// pixels.
    fn anchor(&self, cx: usize, cy: usize) -> (f32, f32) {
        let [px, py, pw, ph] = self.parent;
        let ax = if cx == 0 { self.anchor_min[0] } else { self.anchor_max[0] };
        let ay = if cy == 0 { self.anchor_min[1] } else { self.anchor_max[1] };
        (px + ax * pw, py + ay * ph)
    }
}

const BLUE: Color32 = Color32::from_rgb(90, 170, 255);
const HOVER: Color32 = Color32::from_rgba_premultiplied(90, 150, 220, 150);
/// How near a handle the pointer must be, in points.
const REACH: f32 = 6.0;

/// Where UI elements are and how to change them, in some space of world
/// units: the Scene view's world pixels, or the design view's screen.
pub(crate) trait RectHost {
    fn pick(&self, at: (f32, f32)) -> Option<ObjectId>;
    fn rect(&self, id: ObjectId) -> Option<UiRect>;
    fn set_rect(&mut self, id: ObjectId, rect: [f32; 4]) -> bool;
    fn set_anchors(&mut self, id: ObjectId, min: [f32; 2], max: [f32; 2]) -> bool;
    /// Whether moved and resized edges snap to the parent's edges and
    /// centre.
    fn snaps(&self) -> bool {
        false
    }
}

/// From the host's units to the screen and back.
pub(crate) trait Mapping {
    fn to_screen(&self, at: (f32, f32)) -> Pos2;
    fn to_world(&self, p: Pos2) -> (f32, f32);
    /// Where it's drawn.
    fn clip(&self) -> Rect;
    /// Screen points per unit, for how near snapping reaches.
    fn points_per_unit(&self) -> f32 {
        let (a, b) = (self.to_screen((0.0, 0.0)), self.to_screen((100.0, 0.0)));
        (b.x - a.x).abs() / 100.0
    }
}

impl Mapping for ViewMap {
    fn to_screen(&self, at: (f32, f32)) -> Pos2 {
        ViewMap::to_screen(*self, at)
    }
    fn to_world(&self, p: Pos2) -> (f32, f32) {
        ViewMap::to_world(*self, p)
    }
    fn clip(&self) -> Rect {
        self.image
    }
}

/// The Scene view's elements: the app's world-pixel calls.
pub(crate) struct SceneHost<'a, A>(pub &'a mut A);

impl<A: EditorApp> RectHost for SceneHost<'_, A> {
    fn pick(&self, at: (f32, f32)) -> Option<ObjectId> {
        self.0.ui_pick(at)
    }
    fn rect(&self, id: ObjectId) -> Option<UiRect> {
        self.0.ui_rect(id)
    }
    fn set_rect(&mut self, id: ObjectId, rect: [f32; 4]) -> bool {
        self.0.set_ui_rect(id, rect)
    }
    fn set_anchors(&mut self, id: ObjectId, min: [f32; 2], max: [f32; 2]) -> bool {
        self.0.set_ui_anchors(id, min, max)
    }
}

/// How near (in points) an edge or centre snaps to its parent's.
pub(crate) const SNAP: f32 = 6.0;

/// The offset that brings the nearest of `edges` onto the nearest of
/// `lines` within `reach`, and the line it lands on.
pub(crate) fn snap_offset(edges: &[f32], lines: &[f32], reach: f32) -> Option<(f32, f32)> {
    let mut best: Option<(f32, f32)> = None;
    for &e in edges {
        for &l in lines {
            let d = l - e;
            if d.abs() <= reach && best.is_none_or(|(b, _)| d.abs() < b.abs()) {
                best = Some((d, l));
            }
        }
    }
    best
}

/// What a drag holds.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Grab {
    Move,
    /// The edges that move: left, top, right, bottom.
    Resize([bool; 4]),
    /// An anchor marker: which corner of the anchors (0 min, 1 max) on x
    /// and y.
    Anchor(usize, usize),
}

/// A rect-tool drag in progress.
#[derive(Clone, Copy, Debug)]
pub struct RectDrag {
    id: ObjectId,
    grab: Grab,
    start: UiRect,
    /// Where it was grabbed, in world pixels.
    from: (f32, f32),
    /// The parent's lines it snapped to, x and y, for guides.
    pub(crate) guides: [Option<f32>; 2],
}

fn screen_rect(map: &dyn Mapping, [x, y, w, h]: [f32; 4]) -> Rect {
    Rect::from_min_max(map.to_screen((x, y)), map.to_screen((x + w, y + h)))
}

/// What of the selected element's handles is at `p` (screen points).
fn grab_at(map: &dyn Mapping, u: &UiRect, p: Pos2) -> Option<Grab> {
    for (cx, cy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        let a = map.to_screen(u.anchor(cx, cy));
        // Each marker sits just outside its corner.
        let out = vec2(if cx == 0 { -5.0 } else { 5.0 }, if cy == 0 { -5.0 } else { 5.0 });
        if (a + out).distance(p) <= REACH {
            return Some(Grab::Anchor(cx, cy));
        }
    }
    let r = screen_rect(map, u.rect);
    let near = |a: f32, b: f32| (a - b).abs() <= REACH;
    let (inx, iny) = (
        (r.min.x - REACH..=r.max.x + REACH).contains(&p.x),
        (r.min.y - REACH..=r.max.y + REACH).contains(&p.y),
    );
    let edges = [
        near(p.x, r.min.x) && iny,
        near(p.y, r.min.y) && inx,
        near(p.x, r.max.x) && iny,
        near(p.y, r.max.y) && inx,
    ];
    if edges.iter().any(|&e| e) {
        return Some(Grab::Resize(edges));
    }
    r.contains(p).then_some(Grab::Move)
}

/// Handles the Scene view's pointer for UI elements while stopped. `None`
/// when it isn't about UI (the usual select-and-move takes it), else
/// whether the scene changed.
pub(crate) fn interact(
    response: &Response,
    map: &dyn Mapping,
    app: &mut dyn RectHost,
    selected: &mut Option<ObjectId>,
    drag: &mut Option<RectDrag>,
) -> Option<bool> {
    let pointer = response.interact_pointer_pos();
    if let Some(d) = drag.as_mut() {
        if response.drag_stopped() || !response.dragged_by(egui::PointerButton::Primary) {
            *drag = None;
            return Some(false);
        }
        let Some(p) = pointer else { return Some(false) };
        let at = map.to_world(p);
        let reach = SNAP / map.points_per_unit().max(1e-3);
        let snap = app.snaps() && !response.ctx.input(|i| i.modifiers.alt);
        return Some(apply(app, d, at, snap.then_some(reach)));
    }
    if response.drag_started_by(egui::PointerButton::Primary)
        && let Some(p) = response.ctx.input(|i| i.pointer.press_origin()).or(pointer)
    {
        let at = map.to_world(p);
        let on_selected = selected
            .and_then(|id| app.rect(id).map(|u| (id, u)))
            .and_then(|(id, u)| grab_at(map, &u, p).map(|g| (id, u, g)));
        let target = on_selected.or_else(|| {
            let id = app.pick(at)?;
            Some((id, app.rect(id)?, Grab::Move))
        });
        let (id, start, grab) = target?;
        *selected = Some(id);
        *drag = Some(RectDrag { id, grab, start, from: at, guides: [None; 2] });
        return Some(false);
    }
    if response.clicked()
        && let Some(p) = pointer
        && let Some(id) = app.pick(map.to_world(p))
    {
        *selected = Some(id);
        return Some(false);
    }
    None
}

/// Moves, resizes or re-anchors the dragged element for the pointer at
/// `at` (world pixels), snapping to the parent within `snap` units.
fn apply(app: &mut dyn RectHost, d: &mut RectDrag, at: (f32, f32), snap: Option<f32>) -> bool {
    let (dx, dy) = (at.0 - d.from.0, at.1 - d.from.1);
    let [x, y, w, h] = d.start.rect;
    let [px, py, pw, ph] = d.start.parent;
    let lines = ([px, px + pw / 2.0, px + pw], [py, py + ph / 2.0, py + ph]);
    d.guides = [None; 2];
    match d.grab {
        Grab::Move => {
            let (mut nx, mut ny) = (x + dx, y + dy);
            if let Some(reach) = snap {
                if let Some((o, l)) = snap_offset(&[nx, nx + w / 2.0, nx + w], &lines.0, reach) {
                    nx += o;
                    d.guides[0] = Some(l);
                }
                if let Some((o, l)) = snap_offset(&[ny, ny + h / 2.0, ny + h], &lines.1, reach) {
                    ny += o;
                    d.guides[1] = Some(l);
                }
            }
            app.set_rect(d.id, [nx, ny, w, h])
        }
        Grab::Resize([l, t, r, b]) => {
            let (mut x0, mut y0, mut x1, mut y1) = (x, y, x + w, y + h);
            let mut snapped = |v: f32, axis: usize| {
                let Some(reach) = snap else { return v };
                let ls = if axis == 0 { &lines.0 } else { &lines.1 };
                match snap_offset(&[v], ls, reach) {
                    Some((o, line)) => {
                        d.guides[axis] = Some(line);
                        v + o
                    }
                    None => v,
                }
            };
            if l {
                x0 = snapped(x0 + dx, 0).min(x1);
            }
            if t {
                y0 = snapped(y0 + dy, 1).min(y1);
            }
            if r {
                x1 = snapped(x1 + dx, 0).max(x0);
            }
            if b {
                y1 = snapped(y1 + dy, 1).max(y0);
            }
            app.set_rect(d.id, [x0, y0, x1 - x0, y1 - y0])
        }
        Grab::Anchor(cx, cy) => {
            let u = d.start;
            let [px, py, pw, ph] = u.parent;
            let f = |v: f32, lo: f32, len: f32| {
                if len > 0.0 { ((v - lo) / len).clamp(0.0, 1.0) } else { 0.0 }
            };
            let (fx, fy) = (f(at.0, px, pw), f(at.1, py, ph));
            let (mut min, mut max) = (u.anchor_min, u.anchor_max);
            // Anchors that meet move together, as one point.
            let together = [min[0] == max[0], min[1] == max[1]];
            for (axis, (corner, v)) in [(cx, fx), (cy, fy)].into_iter().enumerate() {
                if together[axis] {
                    (min[axis], max[axis]) = (v, v);
                } else if corner == 0 {
                    min[axis] = v.min(max[axis]);
                } else {
                    max[axis] = v.max(min[axis]);
                }
            }
            app.set_anchors(d.id, min, max)
        }
    }
}

/// Outlines the UI element under the pointer and the selected one, with
/// its handles, pivot and anchor markers.
pub(crate) fn draw(
    painter: &egui::Painter,
    map: &dyn Mapping,
    app: &dyn RectHost,
    selected: Option<ObjectId>,
    hover: Option<Pos2>,
    drag: Option<&RectDrag>,
) {
    let painter = painter.with_clip_rect(map.clip());
    if let Some(h) = hover.and_then(|p| app.pick(map.to_world(p)))
        && Some(h) != selected
        && let Some(u) = app.rect(h)
    {
        painter.rect_stroke(
            screen_rect(map, u.rect),
            0.0,
            Stroke::new(1.0, HOVER),
            StrokeKind::Outside,
        );
    }
    // Guides for what a drag snapped to.
    if let Some(d) = drag {
        let [px, py, pw, ph] = d.start.parent;
        let guide = Stroke::new(1.0, Color32::from_rgb(255, 120, 200));
        if let Some(x) = d.guides[0] {
            painter.line_segment([map.to_screen((x, py)), map.to_screen((x, py + ph))], guide);
        }
        if let Some(y) = d.guides[1] {
            painter.line_segment([map.to_screen((px, y)), map.to_screen((px + pw, y))], guide);
        }
    }
    let Some(id) = selected else { return };
    let Some(u) = app.rect(id) else { return };
    // The parent, faintly: what the anchors are fractions of.
    painter.rect_stroke(
        screen_rect(map, u.parent),
        0.0,
        Stroke::new(1.0, Color32::from_white_alpha(40)),
        StrokeKind::Middle,
    );
    let r = screen_rect(map, u.rect);
    painter.rect_stroke(r, 0.0, Stroke::new(1.5, BLUE), StrokeKind::Middle);
    // Corner and edge handles.
    let handle = |at: Pos2| {
        let b = Rect::from_center_size(at, vec2(6.0, 6.0));
        painter.rect_filled(b, 0.0, Color32::WHITE);
        painter.rect_stroke(b, 0.0, Stroke::new(1.0, BLUE), StrokeKind::Middle);
    };
    for x in [r.min.x, r.center().x, r.max.x] {
        for y in [r.min.y, r.center().y, r.max.y] {
            if (x, y) != (r.center().x, r.center().y) {
                handle(Pos2::new(x, y));
            }
        }
    }
    // The pivot.
    let pivot = Pos2::new(r.min.x + r.width() * u.pivot[0], r.min.y + r.height() * u.pivot[1]);
    painter.circle_stroke(pivot, 4.0, Stroke::new(1.5, BLUE));
    // The anchors: a triangle pointing into each corner of their box.
    for (cx, cy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        let a = map.to_screen(u.anchor(cx, cy));
        let (sx, sy) = (if cx == 0 { -1.0 } else { 1.0 }, if cy == 0 { -1.0 } else { 1.0 });
        let points = vec![a, a + vec2(sx * 9.0, sy * 3.0), a + vec2(sx * 3.0, sy * 9.0)];
        painter.add(egui::Shape::convex_polygon(points, Color32::WHITE, Stroke::new(1.0, BLUE)));
    }
    if u.in_group {
        painter.text(
            r.left_bottom() + vec2(0.0, 4.0),
            egui::Align2::LEFT_TOP,
            "placed by its layout group",
            egui::FontId::proportional(11.0),
            Color32::from_white_alpha(160),
        );
    }
}

/// Unity's anchor presets, for a RectTransform in the Inspector: a menu of
/// sixteen buttons (left, centre, right or stretched across; top, middle,
/// bottom or stretched down). A preset sets the anchors and keeps the
/// element where it is (`Some` asks the app to, with the new anchors);
/// with Shift it also sets the pivot, and with Alt it also moves the
/// element there (and stretches it to fill).
pub fn anchor_presets(ui: &mut Ui, value: &mut dyn Reflect) -> Option<([f32; 2], [f32; 2])> {
    let mut chosen = None;
    ui.horizontal(|ui| {
        ui.menu_button("Anchor Presets", |ui| chosen = preset_grid(ui));
    });
    let (min, max, pivot, position) = chosen?;
    preset_into(value, min, max, pivot, position)
}

/// The sixteen presets' grid (in a menu): the chosen one's (min, max),
/// and whether Shift (pivot too) and Alt (position too) were held.
#[allow(clippy::type_complexity)]
pub(crate) fn preset_grid(ui: &mut Ui) -> Option<([f32; 2], [f32; 2], bool, bool)> {
    let mut chosen = None;
    let mods = ui.input(|i| i.modifiers);
    ui.weak("Shift: also set pivot · Alt: also set position");
    // (min, max) of one axis for each column/row.
    const SPANS: [(f32, f32, &str); 4] =
        [(0.0, 0.0, "start"), (0.5, 0.5, "middle"), (1.0, 1.0, "end"), (0.0, 1.0, "stretch")];
    egui::Grid::new("anchor presets").spacing(vec2(4.0, 4.0)).show(ui, |ui| {
        for &(y0, y1, yn) in &SPANS {
            for &(x0, x1, xn) in &SPANS {
                let (response, painter) =
                    ui.allocate_painter(vec2(30.0, 30.0), egui::Sense::click());
                let r = response.rect.shrink(3.0);
                let hot = response.hovered();
                painter.rect_stroke(
                    r,
                    2.0,
                    Stroke::new(1.0, if hot { Color32::WHITE } else { Color32::GRAY }),
                    StrokeKind::Middle,
                );
                // The anchored box, drawn where it would sit.
                let at = |f: f32, lo: f32, len: f32| lo + f * len;
                let (bx0, bx1) = (
                    at(x0, r.min.x + 6.0, r.width() - 12.0),
                    at(x1, r.min.x + 6.0, r.width() - 12.0),
                );
                let (by0, by1) = (
                    at(y0, r.min.y + 6.0, r.height() - 12.0),
                    at(y1, r.min.y + 6.0, r.height() - 12.0),
                );
                let b = Rect::from_min_max(
                    Pos2::new(bx0 - 3.0, by0 - 3.0),
                    Pos2::new(bx1 + 3.0, by1 + 3.0),
                );
                painter.rect_filled(b, 1.0, if hot { BLUE } else { Color32::from_gray(150) });
                if response.on_hover_text(format!("{xn} · {yn}")).clicked() {
                    chosen = Some(([x0, y0], [x1, y1], mods.shift, mods.alt));
                    ui.close();
                }
            }
            ui.end_row();
        }
    });
    chosen
}

/// Writes a preset into a RectTransform's value where it decides alone
/// (pivot with Shift; everything with Alt), else gives the anchors back for
/// the app to set keeping the element in place.
fn preset_into(
    value: &mut dyn Reflect,
    min: [f32; 2],
    max: [f32; 2],
    pivot: bool,
    position: bool,
) -> Option<([f32; 2], [f32; 2])> {
    let Mut::Struct(s) = value.reflect_mut() else { return None };
    let fx = |v: f32| Fx::from_raw((v * 256.0).round() as i32);
    let mut set = |name: &str, v: FxVec2| {
        let index = s.fields().iter().position(|f| f.name == name);
        if let Some(field) = index.and_then(|i| s.field_mut(i))
            && let Mut::FxVec2(slot) = field.reflect_mut()
        {
            *slot = v;
        }
    };
    let centre = |a: f32, b: f32| (a + b) / 2.0;
    if pivot || position {
        set("pivot", FxVec2::new(fx(centre(min[0], max[0])), fx(centre(min[1], max[1]))));
    }
    if position {
        // Anchors, pivot and place all at once; nothing to keep.
        set("anchor_min", FxVec2::new(fx(min[0]), fx(min[1])));
        set("anchor_max", FxVec2::new(fx(max[0]), fx(max[1])));
        set("position", FxVec2::ZERO);
        return None;
    }
    Some((min, max))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchor_corners_are_fractions_of_the_parent() {
        let u = UiRect {
            rect: [10.0, 10.0, 20.0, 20.0],
            parent: [0.0, 100.0, 200.0, 50.0],
            anchor_min: [0.25, 0.0],
            anchor_max: [0.75, 1.0],
            pivot: [0.5, 0.5],
            in_group: false,
        };
        assert_eq!(u.anchor(0, 0), (50.0, 100.0));
        assert_eq!(u.anchor(1, 1), (150.0, 150.0));
    }

    #[test]
    fn handles_win_over_the_body_near_the_edges() {
        let image = Rect::from_min_size(Pos2::ZERO, vec2(640.0, 360.0));
        let map = ViewMap { image, origin: (0.0, 0.0), zoom: 1.0 };
        let map: &dyn Mapping = &map;
        let u = UiRect {
            rect: [100.0, 100.0, 80.0, 40.0],
            parent: [0.0, 0.0, 640.0, 360.0],
            anchor_min: [0.5, 0.5],
            anchor_max: [0.5, 0.5],
            pivot: [0.5, 0.5],
            in_group: false,
        };
        assert_eq!(grab_at(map, &u, Pos2::new(140.0, 120.0)), Some(Grab::Move));
        assert_eq!(
            grab_at(map, &u, Pos2::new(101.0, 120.0)),
            Some(Grab::Resize([true, false, false, false]))
        );
        assert_eq!(
            grab_at(map, &u, Pos2::new(180.0, 140.0)),
            Some(Grab::Resize([false, false, true, true]))
        );
        assert_eq!(grab_at(map, &u, Pos2::new(315.0, 175.0)), Some(Grab::Anchor(0, 0)));
        assert_eq!(grab_at(map, &u, Pos2::new(10.0, 10.0)), None);
    }
}

#[cfg(test)]
mod snap_tests {
    use super::*;

    #[test]
    fn edges_and_centres_snap_to_the_nearest_line_in_reach() {
        let lines = [0.0, 50.0, 100.0];
        // The right edge (97) is 3 from 100; the left (7) is 7 from 0.
        assert_eq!(snap_offset(&[7.0, 52.0, 97.0], &lines, 4.0), Some((-2.0, 50.0)));
        assert_eq!(snap_offset(&[7.0, 97.0], &lines, 4.0), Some((3.0, 100.0)));
        assert_eq!(snap_offset(&[20.0, 30.0], &lines, 4.0), None);
    }
}
