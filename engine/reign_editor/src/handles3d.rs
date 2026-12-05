//! Move, rotate and scale handles for the selected object in the Scene
//! view's 3D mode, like Unity's: three arrows to drag it along, three rings
//! to turn it about, or three square-ended stalks (and a centre square for
//! all three at once) to stretch it. Arrows and rings follow the world axes
//! ([`HandleSpace::Global`]) or the object's own ([`HandleSpace::Local`]);
//! scale is always along the object's own axes. Holding Ctrl (Cmd on a Mac)
//! snaps: [`MOVE_SNAP`], [`ROTATE_SNAP_DEGREES`] and [`SCALE_SNAP`]. The app
//! applies the change through [`crate::EditorApp::move_3d`],
//! [`crate::EditorApp::rotate_3d`] and [`crate::EditorApp::scale_3d`].

use egui::{Color32, Pos2, Rect, Stroke, Vec2};
use reign_render::{Mat4, VIEW_HEIGHT, VIEW_WIDTH, Vec3};

use crate::scene_view::Orbit;

/// Which handles the 3D Scene view shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tool3D {
    /// Arrows: drag along an axis (W).
    #[default]
    Move,
    /// Rings: turn about an axis (E).
    Rotate,
    /// Square-ended stalks: stretch along one of the object's own axes, or
    /// all three from the centre square (R).
    Scale,
}

/// Which axes the move and rotate handles follow (X toggles), like
/// Unity's Global / Local pivot rotation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HandleSpace {
    /// The world's x, y and z.
    #[default]
    Global,
    /// The object's own axes, as it's turned.
    Local,
}

impl HandleSpace {
    pub fn toggled(self) -> Self {
        match self {
            HandleSpace::Global => HandleSpace::Local,
            HandleSpace::Local => HandleSpace::Global,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            HandleSpace::Global => "Global",
            HandleSpace::Local => "Local",
        }
    }
}

/// With Ctrl / Cmd held, moves go in steps of this many units.
pub const MOVE_SNAP: f32 = 0.25;
/// With Ctrl / Cmd held, turns go in steps of this many degrees.
pub const ROTATE_SNAP_DEGREES: f32 = 15.0;
/// With Ctrl / Cmd held, scale factors go in steps of this much.
pub const SCALE_SNAP: f32 = 0.1;

/// The scale tool's centre square: all three axes at once.
pub(crate) const UNIFORM: usize = 3;

/// A handle being dragged.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct HandleDrag {
    pub object: reign_scene::ObjectId,
    pub tool: Tool3D,
    /// 0 to 2, or [`UNIFORM`] for the scale tool's centre.
    pub axis: usize,
    /// The world direction it works along or about, fixed when the drag
    /// began.
    pub world_axis: [f32; 3],
    /// Where the pointer was when the drag began.
    pub start: Pos2,
    /// For rotation: the pointer's angle round the handle's centre last
    /// frame, and the turn so far.
    pub last_angle: f32,
    pub turned: f32,
}

/// The world's axes, as the rows of [`Handles::new`]'s `axes`.
pub(crate) const WORLD_AXES: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
const COLORS: [Color32; 3] = [
    Color32::from_rgb(235, 70, 70),
    Color32::from_rgb(90, 215, 90),
    Color32::from_rgb(80, 140, 250),
];
const ACTIVE: Color32 = Color32::from_rgb(250, 220, 70);
/// How close, in points, the pointer must be to grab a handle.
const GRAB: f32 = 7.0;
const RING_STEPS: usize = 48;
/// Half the side of the scale handles' squares, in points.
const SQUARE: f32 = 4.5;
/// How far, in points, to drag the centre square (right or up) to double
/// the scale.
const UNIFORM_DRAG: f32 = 100.0;

/// Where the handles are on screen: the Scene view's image in `image`.
pub(crate) struct Handles {
    centre: Vec3,
    /// Length 1 each: the directions the handles work along.
    axes: [Vec3; 3],
    /// The handles' length in units: a constant size on screen.
    size: f32,
    view_projection: Mat4,
    image: Rect,
    eye: Vec3,
}

impl Handles {
    /// Handles at `centre` along `axes` (three world directions; any
    /// length, normalised here).
    pub fn new(orbit: &Orbit, centre: [f32; 3], axes: [[f32; 3]; 3], image: Rect) -> Self {
        let v = |[x, y, z]: [f32; 3]| Vec3::new(x, y, z);
        let centre = v(centre);
        let eye = orbit.eye();
        let axes = std::array::from_fn(|i| {
            let a = v(axes[i]);
            if a.length() > 1e-6 { a.normalize() } else { v(WORLD_AXES[i]) }
        });
        Handles {
            centre,
            axes,
            size: (eye - centre).length() * 0.18,
            view_projection: orbit.view_projection(),
            image,
            eye,
        }
    }

    /// The world direction of handle `axis`, length 1.
    pub fn axis(&self, axis: usize) -> [f32; 3] {
        self.axes[axis.min(2)].to_array()
    }

    /// A point in the world on screen, or `None` behind the camera.
    fn screen(&self, p: Vec3) -> Option<Pos2> {
        let (x, y, _) = crate::scene_view::to_view(&self.view_projection, p.to_array())?;
        Some(Pos2::new(
            self.image.min.x + x / VIEW_WIDTH as f32 * self.image.width(),
            self.image.min.y + y / VIEW_HEIGHT as f32 * self.image.height(),
        ))
    }

    fn arrow(&self, axis: usize) -> Option<(Pos2, Pos2)> {
        Some((self.screen(self.centre)?, self.screen(self.centre + self.axes[axis] * self.size)?))
    }

    fn ring(&self, axis: usize) -> Vec<Pos2> {
        let (u, v) = (self.axes[(axis + 1) % 3], self.axes[(axis + 2) % 3]);
        (0..=RING_STEPS)
            .filter_map(|i| {
                let t = std::f32::consts::TAU * i as f32 / RING_STEPS as f32;
                self.screen(self.centre + (u * t.cos() + v * t.sin()) * self.size)
            })
            .collect()
    }

    /// The handle under `pointer`, if any: 0 to 2, or [`UNIFORM`] for the
    /// scale tool's centre square.
    pub fn hit(&self, tool: Tool3D, pointer: Pos2) -> Option<usize> {
        if tool == Tool3D::Scale
            && let Some(c) = self.screen(self.centre)
            && (pointer - c).abs().max_elem() <= SQUARE + 3.0
        {
            return Some(UNIFORM);
        }
        let mut best: Option<(f32, usize)> = None;
        for axis in 0..3 {
            let d = match tool {
                Tool3D::Move | Tool3D::Scale => match self.arrow(axis) {
                    Some((a, b)) => distance_to_segment(pointer, a, b),
                    None => continue,
                },
                Tool3D::Rotate => self
                    .ring(axis)
                    .windows(2)
                    .map(|w| distance_to_segment(pointer, w[0], w[1]))
                    .fold(f32::MAX, f32::min),
            };
            if d <= GRAB && best.is_none_or(|(b, _)| d < b) {
                best = Some((d, axis));
            }
        }
        best.map(|(_, axis)| axis)
    }

    /// How far along `axis` (in units) the pointer has moved by `moved`.
    pub fn moved_along(&self, axis: usize, moved: Vec2) -> f32 {
        let Some((a, b)) = self.arrow(axis) else { return 0.0 };
        let along = b - a;
        let length2 = along.length_sq();
        if length2 < 1.0 {
            // Pointing straight at the camera: there's no telling.
            return 0.0;
        }
        moved.dot(along) / length2 * self.size
    }

    /// What a scale handle's drag of `moved` points multiplies the scale
    /// by: dragging a square its stalk's length out doubles it, back to the
    /// centre halves it to nothing; the centre square grows dragged right or
    /// up.
    pub fn scale_factor(&self, axis: usize, moved: Vec2) -> f32 {
        if axis == UNIFORM {
            1.0 + (moved.x - moved.y) / UNIFORM_DRAG
        } else {
            1.0 + self.moved_along(axis, moved) / self.size
        }
    }

    /// The pointer's angle round the handles' centre on screen.
    pub fn angle(&self, pointer: Pos2) -> f32 {
        let c = self.screen(self.centre).unwrap_or(pointer);
        (pointer.y - c.y).atan2(pointer.x - c.x)
    }

    /// Which way a turn on screen turns about `axis`: a ring facing the
    /// camera turns against the screen's (y-down) angle.
    pub fn turn_sign(&self, axis: usize) -> f32 {
        if self.axes[axis].dot(self.eye - self.centre) > 0.0 { -1.0 } else { 1.0 }
    }

    pub fn draw(&self, painter: &egui::Painter, tool: Tool3D, hot: Option<usize>) {
        for (axis, &plain) in COLORS.iter().enumerate() {
            let color = if hot == Some(axis) { ACTIVE } else { plain };
            let stroke = Stroke::new(2.0, color);
            match tool {
                Tool3D::Move => {
                    let Some((a, b)) = self.arrow(axis) else { continue };
                    painter.line_segment([a, b], stroke);
                    // The head: a small triangle at the tip.
                    let dir = (b - a).normalized();
                    let side = Vec2::new(-dir.y, dir.x) * 5.0;
                    let back = b - dir * 11.0;
                    painter.add(egui::Shape::convex_polygon(
                        vec![b, back + side, back - side],
                        color,
                        Stroke::NONE,
                    ));
                }
                Tool3D::Rotate => {
                    painter.add(egui::Shape::line(self.ring(axis), stroke));
                }
                Tool3D::Scale => {
                    let Some((a, b)) = self.arrow(axis) else { continue };
                    painter.line_segment([a, b], stroke);
                    painter.rect_filled(
                        Rect::from_center_size(b, Vec2::splat(SQUARE * 2.0)),
                        0.0,
                        color,
                    );
                }
            }
        }
        if let Some(c) = self.screen(self.centre) {
            if tool == Tool3D::Scale {
                let color = if hot == Some(UNIFORM) { ACTIVE } else { Color32::from_gray(220) };
                painter.rect_filled(
                    Rect::from_center_size(c, Vec2::splat(SQUARE * 2.0 + 2.0)),
                    0.0,
                    color,
                );
            } else {
                painter.circle_filled(c, 3.0, Color32::WHITE);
            }
        }
    }
}

/// The wrapped difference between two angles, within ±π.
pub(crate) fn angle_step(from: f32, to: f32) -> f32 {
    let tau = std::f32::consts::TAU;
    (to - from + std::f32::consts::PI).rem_euclid(tau) - std::f32::consts::PI
}

/// `value` to the nearest whole number of `step`s.
pub(crate) fn snap(value: f32, step: f32) -> f32 {
    if step > 0.0 { (value / step).round() * step } else { value }
}

/// A move of `units` along a handle, snapped when `snapping`.
pub(crate) fn move_units(units: f32, snapping: bool) -> f32 {
    if snapping { snap(units, MOVE_SNAP) } else { units }
}

/// A turn of `radians`, snapped to [`ROTATE_SNAP_DEGREES`] when `snapping`.
pub(crate) fn turn_radians(radians: f32, snapping: bool) -> f32 {
    if snapping { snap(radians, ROTATE_SNAP_DEGREES.to_radians()) } else { radians }
}

/// The scale factors for a drag of handle `axis` (or [`UNIFORM`]) that
/// multiplies by `factor`, snapped to [`SCALE_SNAP`] when `snapping`:
/// that factor on the dragged axis (all three for the centre), 1 on the
/// others.
pub(crate) fn scale_factors(axis: usize, factor: f32, snapping: bool) -> [f32; 3] {
    let factor = if snapping { snap(factor, SCALE_SNAP) } else { factor };
    std::array::from_fn(|i| if axis == UNIFORM || axis == i { factor } else { 1.0 })
}

fn distance_to_segment(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let t =
        if ab.length_sq() > 0.0 { ((p - a).dot(ab) / ab.length_sq()).clamp(0.0, 1.0) } else { 0.0 };
    (a + ab * t).distance(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, vec2};

    fn image() -> Rect {
        Rect::from_min_size(pos2(0.0, 0.0), vec2(640.0, 360.0))
    }

    fn handles() -> Handles {
        // The default orbit looks at the origin from (0, 2, 6).
        Handles::new(&Orbit::default(), [0.0; 3], WORLD_AXES, image())
    }

    #[test]
    fn arrows_are_grabbed_near_them_and_moves_follow_the_pointer() {
        let h = handles();
        let (a, b) = h.arrow(0).unwrap();
        assert!(b.x > a.x + 20.0 && (b.y - a.y).abs() < 1.0, "x points right: {a:?} {b:?}");
        let middle = a + (b - a) * 0.5;
        assert_eq!(h.hit(Tool3D::Move, middle + vec2(0.0, 3.0)), Some(0));
        assert_eq!(h.hit(Tool3D::Move, middle + vec2(0.0, 40.0)), None);
        // Dragging the length of the arrow moves one handle length.
        let units = h.moved_along(0, b - a);
        assert!((units - h.size).abs() < 1e-3, "{units} vs {}", h.size);
        assert!(h.moved_along(0, vec2(0.0, 50.0)).abs() < 1e-3, "across the arrow: nothing");
    }

    #[test]
    fn rings_are_grabbed_on_their_rim_and_turn_the_right_way() {
        let h = handles();
        // The y ring lies flat round the object. Its first point is where
        // the x ring crosses it, so take one 45° round instead.
        let rim = h.ring(1)[RING_STEPS / 8];
        assert_eq!(h.hit(Tool3D::Rotate, rim), Some(1));
        // The camera is above (+y) and in front (+z): y and z face it.
        assert_eq!(h.turn_sign(1), -1.0);
        assert_eq!(h.turn_sign(2), -1.0);
        assert!((angle_step(3.0, -3.0) - (std::f32::consts::TAU - 6.0)).abs() < 1e-5);
    }

    #[test]
    fn local_handles_follow_the_objects_axes() {
        // Turned 90° about y: its x points down -z, its z along +x.
        let local = [[0.0, 0.0, -2.0], [0.0, 1.0, 0.0], [3.0, 0.0, 0.0]];
        let h = Handles::new(&Orbit::default(), [0.0; 3], local, image());
        assert_eq!(h.axis(0), [0.0, 0.0, -1.0], "normalised");
        assert_eq!(h.axis(2), [1.0, 0.0, 0.0]);
        // The z arrow now points right on screen, where x's used to.
        let (a, b) = h.arrow(2).unwrap();
        assert!(b.x > a.x + 20.0 && (b.y - a.y).abs() < 1.0, "{a:?} {b:?}");
        assert_eq!(h.hit(Tool3D::Move, a + (b - a) * 0.5), Some(2));
        // Degenerate axes fall back to the world's.
        let flat = Handles::new(&Orbit::default(), [0.0; 3], [[0.0; 3]; 3], image());
        assert_eq!(flat.axis(1), [0.0, 1.0, 0.0]);
    }

    #[test]
    fn scale_handles_stretch_one_axis_or_all_three() {
        let h = handles();
        let (a, b) = h.arrow(0).unwrap();
        assert_eq!(h.hit(Tool3D::Scale, b), Some(0), "the square at the tip");
        assert_eq!(h.hit(Tool3D::Scale, a + vec2(1.0, -1.0)), Some(UNIFORM), "the centre");
        // Out by the stalk's length doubles; in to the centre is nothing.
        assert!((h.scale_factor(0, b - a) - 2.0).abs() < 1e-3);
        assert!(h.scale_factor(0, a - b).abs() < 1e-3);
        assert!((h.scale_factor(UNIFORM, vec2(50.0, -50.0)) - 2.0).abs() < 1e-5, "right and up");
        assert_eq!(scale_factors(1, 1.5, false), [1.0, 1.5, 1.0]);
        assert_eq!(scale_factors(UNIFORM, 0.5, false), [0.5; 3]);
    }

    #[test]
    fn snapping_goes_in_whole_steps() {
        assert_eq!(move_units(0.62, true), 0.5);
        assert_eq!(move_units(0.62, false), 0.62);
        assert_eq!(move_units(-0.13, true), -0.25);
        let r = turn_radians(22.0f32.to_radians(), true);
        assert!((r.to_degrees() - 15.0).abs() < 1e-4, "{}", r.to_degrees());
        assert!((turn_radians(23.0f32.to_radians(), true).to_degrees() - 30.0).abs() < 1e-4);
        let [x, y, _] = scale_factors(0, 1.26, true);
        assert!((x - 1.3).abs() < 1e-5 && y == 1.0, "{x}");
        assert_eq!(HandleSpace::Global.toggled(), HandleSpace::Local);
        assert_eq!(HandleSpace::Local.toggled().label(), "Global");
    }
}
