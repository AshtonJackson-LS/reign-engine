//! Picking and moving objects in the Scene view, stopped or playing.
//!
//! Click selects the topmost object under the cursor: the one with the
//! highest `z`, and of those the one drawn last (later in hierarchy order).
//! Its click box is the first component's [`Bounds`], or a default box,
//! turned and stretched with the object (the box around that).
//!
//! Dragging uses the Scene view's tool (W, E, R, as in 3D): Move moves the
//! selected object, snapped to whole pixels, or to the 16-pixel tile grid
//! while Ctrl is held; Rotate turns it about its position, by the angle
//! the pointer sweeps round it (15° steps with Ctrl); Scale stretches it
//! evenly by how much further from its position the pointer gets (steps of
//! 0.1 with Ctrl).

use egui::{Color32, Pos2, Rect, Response, Stroke, StrokeKind, vec2};
use reign_core::{Fx, FxVec2};
use reign_render::{VIEW_HEIGHT, VIEW_WIDTH};
use reign_scene::{Bounds, ObjectId, Scene, WorldTransform};

use crate::handles3d::{ROTATE_SNAP_DEGREES, SCALE_SNAP, Tool3D};

/// The click box for objects whose components don't give one: a 16-pixel
/// square standing on the position.
pub const DEFAULT_BOUNDS: Bounds = Bounds::new(-8, -16, 16, 16);
pub const TILE: i32 = 16;

const SELECTED: Color32 = Color32::from_rgb(255, 196, 64);
const HOVERED: Color32 = Color32::from_rgba_premultiplied(160, 200, 255, 160);

/// How world pixels map onto the Game view.
#[derive(Clone, Copy, Debug)]
pub struct ViewMap {
    /// Where the frame is drawn, in points.
    pub image: Rect,
    /// The world pixel at the frame's top-left.
    pub origin: (f32, f32),
    pub zoom: f32,
}

impl ViewMap {
    pub fn to_world(self, p: Pos2) -> (f32, f32) {
        let u = (p - self.image.min) / self.image.size();
        (
            self.origin.0 + u.x * VIEW_WIDTH as f32 / self.zoom,
            self.origin.1 + u.y * VIEW_HEIGHT as f32 / self.zoom,
        )
    }

    pub fn to_screen(self, (x, y): (f32, f32)) -> Pos2 {
        let u = vec2(
            (x - self.origin.0) * self.zoom / VIEW_WIDTH as f32,
            (y - self.origin.1) * self.zoom / VIEW_HEIGHT as f32,
        );
        self.image.min + u * self.image.size()
    }

    fn rect(self, (x, y, w, h): (f32, f32, f32, f32)) -> Rect {
        Rect::from_min_max(self.to_screen((x, y)), self.to_screen((x + w, y + h)))
    }
}

/// An object's position in world pixels.
fn position(scene: &Scene, id: ObjectId) -> (f32, f32) {
    let p = scene.world_position(id);
    (p.x.to_f32(), p.y.to_f32())
}

/// The object's click box in world pixels: x, y, w, h. A turned or
/// stretched object's is the upright box round its turned, stretched one.
pub fn world_box(scene: &Scene, id: ObjectId) -> (f32, f32, f32, f32) {
    let b = scene.bounds(id).unwrap_or(DEFAULT_BOUNDS);
    let t = scene.world_transform(id);
    if !t.is_turned_or_scaled() {
        let (x, y) = position(scene, id);
        return (x + b.x as f32, y + b.y as f32, b.w as f32, b.h as f32);
    }
    let corners = box_corners(&t, b);
    let (mut lo, mut hi) = (corners[0], corners[0]);
    for c in &corners[1..] {
        lo = (lo.0.min(c.0), lo.1.min(c.1));
        hi = (hi.0.max(c.0), hi.1.max(c.1));
    }
    (lo.0, lo.1, hi.0 - lo.0, hi.1 - lo.1)
}

/// The corners of box `b` (relative to the object) in the world, in
/// order round it.
fn box_corners(t: &WorldTransform, b: Bounds) -> [(f32, f32); 4] {
    let (sx, sy) = t.scale.to_f32();
    let (sin, cos) = t.rotation.to_f32().to_radians().sin_cos();
    let (px, py) = t.position.to_f32();
    let (x0, y0, x1, y1) = (b.x as f32, b.y as f32, (b.x + b.w) as f32, (b.y + b.h) as f32);
    [(x0, y0), (x1, y0), (x1, y1), (x0, y1)].map(|(x, y)| {
        let (x, y) = (x * sx, y * sy);
        (px + x * cos - y * sin, py + x * sin + y * cos)
    })
}

/// The topmost active object whose box holds `(x, y)`.
pub fn pick(scene: &Scene, (x, y): (f32, f32)) -> Option<ObjectId> {
    let order = scene.walk();
    order
        .iter()
        .enumerate()
        .filter(|(_, id)| scene.is_active(**id))
        .filter(|(_, id)| {
            let (bx, by, bw, bh) = world_box(scene, **id);
            (bx..bx + bw).contains(&x) && (by..by + bh).contains(&y)
        })
        .max_by_key(|(i, id)| (scene.transform(**id).map_or(0, |t| t.z), *i))
        .map(|(_, id)| *id)
}

/// A drag in progress: the object, where it was grabbed relative to its
/// position, and its own rotation and scale when it was.
#[derive(Clone, Copy, Debug)]
pub struct Drag {
    id: ObjectId,
    grab: (f32, f32),
    rotation: Fx,
    scale: FxVec2,
}

/// Handles the Game view's pointer while not playing: select, and move,
/// turn or stretch with `tool`. `snap` (Ctrl) snaps to the tile grid, 15°
/// or tenths. Returns true when the scene changed.
pub fn interact(
    response: &Response,
    map: &ViewMap,
    scene: &mut Scene,
    selected: &mut Option<ObjectId>,
    drag: &mut Option<Drag>,
    tool: Tool3D,
    snap: bool,
) -> bool {
    let pointer = response.interact_pointer_pos();
    if response.clicked()
        && let Some(p) = pointer
    {
        *selected = pick(scene, map.to_world(p));
    }
    if response.drag_started_by(egui::PointerButton::Primary)
        && let Some(p) = response.ctx.input(|i| i.pointer.press_origin()).or(pointer)
    {
        // Measured from where the button went down, not from where the
        // drag threshold was crossed, so the object tracks the cursor.
        let at = map.to_world(p);
        // Grab the selection if the press is on it, else whatever is there.
        let on_selected = selected.filter(|id| {
            let (bx, by, bw, bh) = world_box(scene, *id);
            (bx..bx + bw).contains(&at.0) && (by..by + bh).contains(&at.1)
        });
        let target = on_selected.or_else(|| pick(scene, at));
        *selected = target.or(*selected);
        *drag = target.map(|id| {
            let (x, y) = position(scene, id);
            let own = scene.transform(id).copied().unwrap_or_default();
            Drag { id, grab: (x - at.0, y - at.1), rotation: own.rotation, scale: own.scale }
        });
    }
    let mut moved = false;
    if response.dragged_by(egui::PointerButton::Primary)
        && let (Some(d), Some(p)) = (*drag, pointer)
        && scene.contains(d.id)
    {
        let at = map.to_world(p);
        moved = match tool {
            Tool3D::Move => move_to(scene, &d, at, snap),
            Tool3D::Rotate => turn_to(scene, &d, at, snap),
            Tool3D::Scale => stretch_to(scene, &d, at, snap),
        };
    }
    if response.drag_stopped() {
        *drag = None;
    }
    moved
}

/// Moves the dragged object so its position keeps its offset from the
/// pointer at world point `at`.
fn move_to(scene: &mut Scene, d: &Drag, at: (f32, f32), tile_snap: bool) -> bool {
    let (mut x, mut y) = ((at.0 + d.grab.0).round() as i32, (at.1 + d.grab.1).round() as i32);
    if tile_snap {
        let snap = |v: i32| (v as f32 / TILE as f32).round() as i32 * TILE;
        (x, y) = (snap(x), snap(y));
    }
    let target = FxVec2::from_px(x, y);
    if scene.world_position(d.id) == target {
        return false;
    }
    scene.set_world_position(d.id, target);
    true
}

/// The pointer at `at` measured from the dragged object's position, and
/// where it was grabbed measured the same way.
fn from_pivot(scene: &Scene, d: &Drag, at: (f32, f32)) -> ((f32, f32), (f32, f32)) {
    let (px, py) = position(scene, d.id);
    ((at.0 - px, at.1 - py), (-d.grab.0, -d.grab.1))
}

/// Turns the dragged object by the angle the pointer has swept round its
/// position since the grab.
fn turn_to(scene: &mut Scene, d: &Drag, at: (f32, f32), snap: bool) -> bool {
    let (now, grab) = from_pivot(scene, d, at);
    if now.0.hypot(now.1) < 1.0 || grab.0.hypot(grab.1) < 1.0 {
        return false;
    }
    let swept = (now.1.atan2(now.0) - grab.1.atan2(grab.0)).to_degrees();
    let mut degrees = d.rotation.to_f32() + swept;
    if snap {
        degrees = (degrees / ROTATE_SNAP_DEGREES).round() * ROTATE_SNAP_DEGREES;
    }
    let rotation = fx(degrees).wrap_deg();
    let Some(t) = scene.transform_mut(d.id) else { return false };
    if t.rotation == rotation {
        return false;
    }
    t.rotation = rotation;
    true
}

/// Stretches the dragged object evenly by how much further from its
/// position the pointer is than where it was grabbed.
fn stretch_to(scene: &mut Scene, d: &Drag, at: (f32, f32), snap: bool) -> bool {
    let (now, grab) = from_pivot(scene, d, at);
    let from = grab.0.hypot(grab.1);
    if from < 1.0 {
        return false;
    }
    let factor = now.0.hypot(now.1) / from;
    let axis = |v: Fx| {
        let mut v = v.to_f32() * factor;
        if snap {
            v = (v / SCALE_SNAP).round() * SCALE_SNAP;
        }
        fx(v)
    };
    let scale = FxVec2::new(axis(d.scale.x), axis(d.scale.y));
    let Some(t) = scene.transform_mut(d.id) else { return false };
    if t.scale == scale {
        return false;
    }
    t.scale = scale;
    true
}

/// The nearest `Fx` to `v`.
fn fx(v: f32) -> Fx {
    Fx::from_raw((v * Fx::ONE.raw() as f32).round() as i32)
}

/// Outlines the hovered and selected objects and draws the move handle.
pub fn draw(
    painter: &egui::Painter,
    map: &ViewMap,
    scene: &Scene,
    selected: Option<ObjectId>,
    hover: Option<Pos2>,
    tool: Tool3D,
) {
    let painter = painter.with_clip_rect(map.image);
    if let Some(hovered) = hover.and_then(|p| pick(scene, map.to_world(p)))
        && Some(hovered) != selected
    {
        painter.rect_stroke(
            map.rect(world_box(scene, hovered)),
            0.0,
            Stroke::new(1.0, HOVERED),
            StrokeKind::Outside,
        );
    }
    let Some(id) = selected.filter(|id| scene.contains(*id)) else { return };
    let t = scene.world_transform(id);
    if !t.is_turned_or_scaled() {
        painter.rect_stroke(
            map.rect(world_box(scene, id)),
            0.0,
            Stroke::new(1.5, SELECTED),
            StrokeKind::Outside,
        );
    } else {
        // Its own box, turned and stretched with it.
        let b = scene.bounds(id).unwrap_or(DEFAULT_BOUNDS);
        let corners = box_corners(&t, b).map(|c| map.to_screen(c));
        painter.add(egui::Shape::closed_line(corners.to_vec(), Stroke::new(1.5, SELECTED)));
    }
    // The pivot with the tool's handle on its own two axes: drag anywhere
    // on the object to use it.
    let pivot = map.to_screen(position(scene, id));
    let x_axis = Color32::from_rgb(230, 90, 90);
    let y_axis = Color32::from_rgb(110, 210, 110);
    let len = 22.0;
    let (sin, cos) = t.rotation.to_f32().to_radians().sin_cos();
    let (right, up) = (vec2(cos, sin) * len, vec2(sin, -cos) * len);
    match tool {
        Tool3D::Move => {
            painter.arrow(pivot, right, Stroke::new(2.0, x_axis));
            painter.arrow(pivot, up, Stroke::new(2.0, y_axis));
        }
        Tool3D::Rotate => {
            painter.circle_stroke(pivot, len, Stroke::new(2.0, Color32::from_rgb(110, 160, 240)));
            painter.line_segment([pivot, pivot + right], Stroke::new(2.0, x_axis));
        }
        Tool3D::Scale => {
            for (axis, color) in [(right, x_axis), (up, y_axis)] {
                painter.line_segment([pivot, pivot + axis], Stroke::new(2.0, color));
                painter.rect_filled(
                    Rect::from_center_size(pivot + axis, vec2(6.0, 6.0)),
                    0.0,
                    color,
                );
            }
        }
    }
    painter.rect_filled(Rect::from_center_size(pivot, vec2(6.0, 6.0)), 0.0, SELECTED);
    let label = scene.name(id).unwrap_or("?");
    painter.text(
        pivot + vec2(8.0, 6.0),
        egui::Align2::LEFT_TOP,
        label,
        egui::FontId::proportional(12.0),
        SELECTED,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rotate_and_scale_tools_turn_and_stretch_about_the_position() {
        let mut scene = Scene::new();
        let id = scene.spawn("thing");
        scene.transform_mut(id).unwrap().position = FxVec2::from_px(100, 100);
        let own = reign_scene::Transform::default();
        // Grabbed 10 to the right of its position.
        let d = Drag { id, grab: (-10.0, 0.0), rotation: own.rotation, scale: own.scale };
        // Dragged round to 10 below: a quarter turn clockwise.
        assert!(turn_to(&mut scene, &d, (100.0, 110.0), false));
        assert_eq!(scene.transform(id).unwrap().rotation, Fx::from_px(90));
        // A little short of 45°, snapped to 15° steps.
        assert!(turn_to(&mut scene, &d, (110.0, 109.0), true));
        assert_eq!(scene.transform(id).unwrap().rotation, Fx::from_px(45));
        // Dragged out to 25 away: two and a half times the size.
        assert!(stretch_to(&mut scene, &d, (125.0, 100.0), false));
        assert_eq!(scene.transform(id).unwrap().scale, FxVec2::new(fx(2.5), fx(2.5)));
        // Its click box is the box round its turned, stretched one.
        let t = scene.transform_mut(id).unwrap();
        t.rotation = Fx::from_px(90);
        t.scale = FxVec2::from_px(2, 1);
        let (x, y, w, h) = world_box(&scene, id);
        let near = |a: f32, b: f32| (a - b).abs() < 0.01;
        // The default box is 16 wide and 16 tall standing on the position:
        // stretched and turned a quarter, it lies to the right, 16 wide and
        // 32 tall.
        assert!(
            near(x, 100.0) && near(y, 84.0) && near(w, 16.0) && near(h, 32.0),
            "{x} {y} {w} {h}"
        );
    }

    #[test]
    fn picking_and_gizmos_use_the_same_zoomed_world_coordinates() {
        let image = Rect::from_min_size(egui::pos2(80.0, 50.0), vec2(1280.0, 720.0));
        for zoom in [0.125, 0.5, 1.0, 2.0, 8.0] {
            let map = ViewMap { image, origin: (1234.0, -80.0), zoom };
            let size = (VIEW_WIDTH as f32 / zoom, VIEW_HEIGHT as f32 / zoom);
            assert_eq!(map.to_world(image.min), map.origin);
            assert_eq!(map.to_world(image.max), (1234.0 + size.0, -80.0 + size.1));
            let world = (1434.0, 40.0);
            let round_trip = map.to_world(map.to_screen(world));
            assert!((round_trip.0 - world.0).abs() < 0.001);
            assert!((round_trip.1 - world.1).abs() < 0.001);
        }
    }
}
