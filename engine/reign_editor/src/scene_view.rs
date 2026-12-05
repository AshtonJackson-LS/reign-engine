use reign_render::{Camera3D, Mat4, Projection, VIEW_ASPECT, VIEW_HEIGHT, VIEW_WIDTH, Vec3};

/// An editor camera, independent of the simulation and the player's camera.
#[derive(Clone, Copy, Debug)]
pub struct SceneView {
    pub origin: (f32, f32),
    pub zoom: f32,
    /// The object selected in the editor, if any, when the view is drawn:
    /// for gizmos that show only the selection.
    pub selected: Option<reign_scene::ObjectId>,
    /// The Scene view's 3D mode: 3D is drawn through [`SceneView::orbit`]
    /// instead of the scene's own 3D camera, and the mouse moves that.
    pub three_d: bool,
    /// The editor's 3D camera.
    pub orbit: Orbit,
}

impl SceneView {
    pub fn new(origin: (f32, f32)) -> Self {
        Self { origin, zoom: 1.0, selected: None, three_d: false, orbit: Orbit::default() }
    }

    /// What 3D is seen through: the orbit camera in 3D mode, else `None`
    /// (the scene's own camera).
    pub fn camera3d(&self) -> Option<Camera3D> {
        self.three_d.then(|| self.orbit.camera())
    }

    pub fn size(self) -> (f32, f32) {
        (VIEW_WIDTH as f32 / self.zoom, VIEW_HEIGHT as f32 / self.zoom)
    }

    pub(crate) fn pan(&mut self, delta: egui::Vec2, image: egui::Rect) {
        let (w, h) = self.size();
        self.origin.0 -= delta.x * w / image.width();
        self.origin.1 -= delta.y * h / image.height();
    }

    pub(crate) fn zoom_at(&mut self, factor: f32, uv: egui::Vec2) {
        let before = self.size();
        self.zoom = (self.zoom * factor).clamp(0.125, 8.0);
        let after = self.size();
        self.origin.0 += uv.x * (before.0 - after.0);
        self.origin.1 += uv.y * (before.1 - after.1);
    }

    /// Partway (`t`, 0 to 1) from `self` to `to`: for gliding to a framed
    /// object instead of jumping.
    pub(crate) fn lerp(&self, to: &SceneView, t: f32) -> SceneView {
        let mix = |a: f32, b: f32| a + (b - a) * t;
        SceneView {
            origin: (mix(self.origin.0, to.origin.0), mix(self.origin.1, to.origin.1)),
            // Zoom eases evenly in scale, not linearly.
            zoom: (self.zoom.ln() + (to.zoom.ln() - self.zoom.ln()) * t).exp(),
            orbit: self.orbit.lerp(&to.orbit, t),
            ..*to
        }
    }

    pub(crate) fn focus(&mut self, (x, y, w, h): (f32, f32, f32, f32)) {
        self.zoom =
            (VIEW_WIDTH as f32 / (w + 64.0)).min(VIEW_HEIGHT as f32 / (h + 64.0)).clamp(0.125, 2.0);
        let size = self.size();
        self.origin = (x + w / 2.0 - size.0 / 2.0, y + h / 2.0 - size.1 / 2.0);
    }
}

/// The Scene view's 3D camera: it circles `target` at `distance`, turned
/// `yaw` radians about y (0 looks down -z) and tilted `pitch` radians down
/// onto it. Editor state only, so floats.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Orbit {
    pub target: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    /// Orthographic (no perspective), the height shown at the target's
    /// distance kept, like the Scene gizmo's Iso switch in Unity.
    pub ortho: bool,
}

impl Default for Orbit {
    /// Where the scene's default 3D camera is: (0, 2, 6), looking at the
    /// origin.
    fn default() -> Self {
        Orbit {
            target: [0.0; 3],
            yaw: 0.0,
            pitch: (2.0f32).atan2(6.0),
            distance: 40f32.sqrt(),
            ortho: false,
        }
    }
}

/// Just short of straight up or down, where "up" would be lost.
const MAX_PITCH: f32 = 1.55;

impl Orbit {
    fn target(&self) -> Vec3 {
        let [x, y, z] = self.target;
        Vec3::new(x, y, z)
    }

    /// From the target towards the eye, length 1.
    fn back(&self) -> Vec3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        Vec3::new(cp * sy, sp, cp * cy)
    }

    pub fn eye(&self) -> Vec3 {
        self.target() + self.back() * self.distance
    }

    pub fn camera(&self) -> Camera3D {
        if self.ortho {
            // Backed well off, so nothing in view is behind the eye; the
            // projection doesn't shrink with distance.
            let back = self.distance.max(1.0) * 50.0;
            return Camera3D {
                eye: self.target() + self.back() * back,
                target: self.target(),
                up: Vec3::Y,
                projection: Projection::Orthographic { height: self.span() },
                near: 0.1,
                far: back * 2.0 + 1000.0,
            };
        }
        Camera3D {
            eye: self.eye(),
            target: self.target(),
            up: Vec3::Y,
            projection: Projection::Perspective { fov_y: 60f32.to_radians() },
            near: (self.distance * 0.01).clamp(0.01, 1.0),
            far: (self.distance * 100.0).max(1000.0),
        }
    }

    /// How many units the view spans top to bottom at the target.
    fn span(&self) -> f32 {
        2.0 * self.distance * (30f32.to_radians()).tan()
    }

    /// The way the camera looks, length 1.
    pub fn forward(&self) -> Vec3 {
        -self.back()
    }

    /// The camera's right and up, length 1.
    pub fn right_up(&self) -> (Vec3, Vec3) {
        let back = self.back();
        let right = Vec3::Y.cross(back).normalize();
        (right, back.cross(right))
    }

    /// Turns the camera where it stands (Unity's right-mouse look): the
    /// eye stays put and the target swings round it.
    pub(crate) fn look(&mut self, delta: egui::Vec2) {
        let eye = self.eye();
        self.yaw -= delta.x * 0.005;
        self.pitch = (self.pitch + delta.y * 0.005).clamp(-MAX_PITCH, MAX_PITCH);
        let t = eye - self.back() * self.distance;
        self.target = [t.x, t.y, t.z];
    }

    /// Flies by `right`, `up` (the world's) and `forward` units, the eye
    /// and target together.
    pub(crate) fn fly(&mut self, right: f32, up: f32, forward: f32) {
        let (r, _) = self.right_up();
        let step = r * right + Vec3::Y * up + self.forward() * forward;
        let t = self.target() + step;
        self.target = [t.x, t.y, t.z];
    }

    /// Looks along `-axis` (from the `axis` side of the target), keeping
    /// the target: the Scene gizmo's views. Straight up or down keeps the
    /// current turn.
    pub(crate) fn align(&mut self, axis: [f32; 3]) {
        let [x, y, z] = axis;
        if x.abs() + z.abs() > 1e-4 {
            self.yaw = x.atan2(z);
        }
        self.pitch = y.clamp(-1.0, 1.0).asin().clamp(-MAX_PITCH, MAX_PITCH);
    }

    /// Partway (`t`, 0 to 1) from `self` to `to`, the short way round.
    pub(crate) fn lerp(&self, to: &Orbit, t: f32) -> Orbit {
        let mix = |a: f32, b: f32| a + (b - a) * t;
        let tau = std::f32::consts::TAU;
        let turn =
            (to.yaw - self.yaw + std::f32::consts::PI).rem_euclid(tau) - std::f32::consts::PI;
        Orbit {
            target: std::array::from_fn(|k| mix(self.target[k], to.target[k])),
            yaw: self.yaw + turn * t,
            pitch: mix(self.pitch, to.pitch),
            distance: (self.distance.ln() + (to.distance.ln() - self.distance.ln()) * t).exp(),
            ortho: to.ortho,
        }
    }

    /// World to clip space, for picking and gizmos.
    pub fn view_projection(&self) -> Mat4 {
        self.camera().view_projection(VIEW_ASPECT)
    }

    /// Turns round the target by a mouse drag of `delta` points.
    pub(crate) fn orbit(&mut self, delta: egui::Vec2) {
        self.yaw -= delta.x * 0.01;
        self.pitch = (self.pitch + delta.y * 0.01).clamp(-MAX_PITCH, MAX_PITCH);
    }

    /// Slides the target (and the eye with it) so what's under the cursor
    /// follows a drag of `delta` points across `image`.
    pub(crate) fn pan(&mut self, delta: egui::Vec2, image: egui::Rect) {
        let (right, up) = self.right_up();
        let per_point = self.span() / image.height().max(1.0);
        let shift = right * (-delta.x * per_point) + up * (delta.y * per_point);
        let t = self.target() + shift;
        self.target = [t.x, t.y, t.z];
    }

    /// Moves in by `factor` (above 1) or out (below 1).
    pub(crate) fn dolly(&mut self, factor: f32) {
        self.distance = (self.distance / factor).clamp(0.05, 10_000.0);
    }

    /// Centres on a sphere at `centre` of `radius` and backs off to fit it.
    pub(crate) fn focus(&mut self, centre: [f32; 3], radius: f32) {
        self.target = centre;
        self.distance = (radius.max(0.25) * 2.5).max(1.0);
    }

    /// Where `point` lands in the view, in view pixels (640x360, y down),
    /// and its clip w (its distance in front), or `None` behind the camera.
    pub fn to_view(&self, point: [f32; 3]) -> Option<(f32, f32, f32)> {
        to_view(&self.view_projection(), point)
    }

    /// The ray through the view pixel `at` (640x360, y down): it starts at
    /// the eye and its direction is length 1. Undoes the view-projection, so
    /// it passes through whatever [`Orbit::to_view`] puts at `at`.
    pub fn ray(&self, at: (f32, f32)) -> ([f32; 3], [f32; 3]) {
        if self.ortho {
            // Parallel rays, from the pixel's place on the plane through
            // the eye.
            let camera = self.camera();
            let (right, up) = self.right_up();
            let span = self.span();
            let nx = at.0 / VIEW_WIDTH as f32 - 0.5;
            let ny = 0.5 - at.1 / VIEW_HEIGHT as f32;
            let o = camera.eye + right * (nx * span * VIEW_ASPECT) + up * (ny * span);
            return (o.to_array(), self.forward().to_array());
        }
        let eye = self.eye();
        let forward = (self.target() - eye).normalize();
        let Some(inverse) = self.view_projection().inverse() else {
            return (eye.to_array(), forward.to_array());
        };
        let nx = at.0 / VIEW_WIDTH as f32 * 2.0 - 1.0;
        let ny = 1.0 - at.1 / VIEW_HEIGHT as f32 * 2.0;
        // Two depths along the pixel's line of sight: near and halfway.
        let near = inverse.transform_point(Vec3::new(nx, ny, 0.0));
        let far = inverse.transform_point(Vec3::new(nx, ny, 0.5));
        let dir = (far - near).normalize();
        let dir = if dir.dot(forward) < 0.0 { -dir } else { dir };
        (eye.to_array(), dir.to_array())
    }

    /// The nearest of `spheres` (an id, a centre and a radius each) under
    /// the view pixel `at`.
    pub fn pick<T: Copy>(
        &self,
        at: (f32, f32),
        spheres: impl IntoIterator<Item = (T, [f32; 3], f32)>,
    ) -> Option<T> {
        let vp = self.view_projection();
        // Clip-space units of height per world unit at distance w = 1.
        let scale = vp.cols[1][1].abs();
        let mut best: Option<(f32, T)> = None;
        for (id, centre, radius) in spheres {
            let Some((x, y, w)) = to_view(&vp, centre) else { continue };
            // Half the view's height is one clip unit; never smaller than
            // a few pixels, so tiny or far things can still be clicked.
            let r = (radius * scale / w * VIEW_HEIGHT as f32 / 2.0).max(6.0);
            let (dx, dy) = (at.0 - x, at.1 - y);
            if dx * dx + dy * dy <= r * r && best.is_none_or(|(d, _)| w < d) {
                best = Some((w, id));
            }
        }
        best.map(|(_, id)| id)
    }
}

/// A part of the Scene view's orientation gizmo.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum GizmoPart {
    /// Look along this axis's opposite: from +x, -y and so on.
    Axis([f32; 3]),
    /// The middle: perspective or orthographic.
    Middle,
}

/// Where the orientation gizmo sits in `rect`, and how far it reaches.
fn gizmo_circle(rect: egui::Rect) -> (egui::Pos2, f32) {
    (rect.right_top() + egui::vec2(-46.0, 46.0), 40.0)
}

/// Whether `p` is over the orientation gizmo, so clicks there don't
/// select what's behind it.
pub(crate) fn over_axis_gizmo(rect: egui::Rect, p: egui::Pos2) -> bool {
    let (centre, radius) = gizmo_circle(rect);
    (p - centre).length() <= radius
}

/// The orientation gizmo in the top-right corner of `rect` (the view's
/// image): the world's axes as the camera sees them, x red, y green, z
/// blue. Draws it, and returns the part under `pointer`.
pub(crate) fn axis_gizmo(
    painter: &egui::Painter,
    rect: egui::Rect,
    orbit: &Orbit,
    pointer: Option<egui::Pos2>,
) -> Option<GizmoPart> {
    use egui::{Color32, FontId, Stroke, vec2};
    let (centre, reach) = gizmo_circle(rect);
    let length = reach - 14.0;
    let (right, up) = orbit.right_up();
    let forward = orbit.forward();
    let colours = [
        Color32::from_rgb(230, 70, 70),
        Color32::from_rgb(110, 205, 70),
        Color32::from_rgb(70, 130, 235),
    ];
    // Six ends, furthest first so nearer ones draw over them.
    let mut ends: Vec<(f32, [f32; 3], usize, bool)> = Vec::new();
    for (k, _) in colours.iter().enumerate() {
        for positive in [true, false] {
            let mut axis = [0.0; 3];
            axis[k] = if positive { 1.0 } else { -1.0 };
            let v = Vec3::new(axis[0], axis[1], axis[2]);
            ends.push((v.dot(forward), axis, k, positive));
        }
    }
    ends.sort_by(|a, b| b.0.total_cmp(&a.0));
    let at = |axis: [f32; 3]| {
        let v = Vec3::new(axis[0], axis[1], axis[2]);
        centre + vec2(v.dot(right), -v.dot(up)) * length
    };
    let radius = |positive: bool| if positive { 8.0 } else { 5.5 };
    let hovered = pointer.and_then(|p| {
        if (p - centre).length() <= 7.0 {
            return Some(GizmoPart::Middle);
        }
        ends.iter()
            .rev()
            .find(|(_, axis, _, positive)| (p - at(*axis)).length() <= radius(*positive) + 2.0)
            .map(|&(_, axis, ..)| GizmoPart::Axis(axis))
    });
    painter.circle_filled(centre, reach, Color32::from_black_alpha(70));
    for &(_, axis, k, positive) in &ends {
        let end = at(axis);
        let hot = hovered == Some(GizmoPart::Axis(axis));
        let colour = if positive { colours[k] } else { Color32::from_gray(150) };
        let colour = if hot { colour.gamma_multiply(1.4) } else { colour };
        if positive {
            painter.line_segment([centre, end], Stroke::new(2.0, colour));
        }
        painter.circle_filled(end, radius(positive) + if hot { 1.5 } else { 0.0 }, colour);
        if positive {
            painter.text(
                end,
                egui::Align2::CENTER_CENTER,
                ["X", "Y", "Z"][k],
                FontId::proportional(10.0),
                Color32::BLACK,
            );
        }
    }
    let middle_hot = hovered == Some(GizmoPart::Middle);
    painter.rect_filled(
        egui::Rect::from_center_size(centre, vec2(10.0, 10.0)),
        2.0,
        if middle_hot { Color32::WHITE } else { Color32::from_gray(200) },
    );
    painter.text(
        centre + vec2(0.0, length + 22.0),
        egui::Align2::CENTER_CENTER,
        if orbit.ortho { "Iso" } else { "Persp" },
        FontId::proportional(11.0),
        Color32::from_gray(210),
    );
    hovered
}

/// Outlines a box (eight world corners, as [`crate::EditorApp::box_3d`]
/// gives them) in the view drawn into `rect`.
pub(crate) fn outline_box(
    painter: &egui::Painter,
    rect: egui::Rect,
    orbit: &Orbit,
    corners: &[[f32; 3]; 8],
    colour: egui::Color32,
) {
    let vp = orbit.view_projection();
    let at: Vec<Option<egui::Pos2>> = corners
        .iter()
        .map(|&c| {
            to_view(&vp, c).map(|(x, y, _)| {
                rect.min
                    + egui::vec2(
                        x / VIEW_WIDTH as f32 * rect.width(),
                        y / VIEW_HEIGHT as f32 * rect.height(),
                    )
            })
        })
        .collect();
    for i in 0..8usize {
        for k in 0..3 {
            let j = i | (1 << k);
            if j == i {
                continue;
            }
            if let (Some(a), Some(b)) = (at[i], at[j]) {
                painter.line_segment([a, b], egui::Stroke::new(1.5, colour));
            }
        }
    }
}

/// `point` through `view_projection` into view pixels, with its clip w;
/// `None` behind the camera.
pub fn to_view(view_projection: &Mat4, [x, y, z]: [f32; 3]) -> Option<(f32, f32, f32)> {
    let [cx, cy, _, w] = *view_projection * [x, y, z, 1.0];
    (w > 1e-4).then(|| {
        let (nx, ny) = (cx / w, cy / w);
        ((nx + 1.0) * 0.5 * VIEW_WIDTH as f32, (1.0 - ny) * 0.5 * VIEW_HEIGHT as f32, w)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Rect, pos2, vec2};

    #[test]
    fn the_default_orbit_matches_the_scenes_default_camera() {
        let orbit = Orbit::default();
        assert!((orbit.eye() - Vec3::new(0.0, 2.0, 6.0)).length() < 1e-4);
        let (x, y, _) = orbit.to_view([0.0; 3]).unwrap();
        assert!((x - 320.0).abs() < 0.01 && (y - 180.0).abs() < 0.01, "the target is centred");
        assert!(orbit.to_view([0.0, 2.0, 20.0]).is_none(), "behind the camera");
    }

    #[test]
    fn orbiting_keeps_the_distance_and_stops_short_of_the_poles() {
        let mut orbit = Orbit::default();
        orbit.orbit(vec2(157.0, -10_000.0));
        assert!((orbit.eye().length() - orbit.distance).abs() < 1e-3);
        assert_eq!(orbit.pitch, -MAX_PITCH);
        // A quarter turn left of the start: from +z round to -x.
        let mut quarter = Orbit::default();
        quarter.orbit(vec2(-157.08, 0.0));
        assert!(quarter.eye().x > 5.0 && quarter.eye().z.abs() < 0.01, "{:?}", quarter.eye());
    }

    #[test]
    fn panning_moves_what_is_under_the_cursor_with_it() {
        let mut orbit = Orbit { pitch: 0.0, ..Orbit::default() };
        let image = Rect::from_min_size(pos2(0.0, 0.0), vec2(640.0, 360.0));
        let before = orbit.to_view([1.0, 0.5, 0.0]).unwrap();
        orbit.pan(vec2(40.0, 20.0), image);
        let after = orbit.to_view([1.0, 0.5, 0.0]).unwrap();
        assert!((after.0 - before.0 - 40.0).abs() < 0.5, "{before:?} -> {after:?}");
        assert!((after.1 - before.1 - 20.0).abs() < 0.5);
    }

    #[test]
    fn looking_turns_on_the_spot_and_flying_moves_along_the_view() {
        let mut orbit = Orbit::default();
        let eye = orbit.eye();
        orbit.look(vec2(120.0, -40.0));
        assert!((orbit.eye() - eye).length() < 1e-4, "the eye stays put");
        // Mouse right turns right: the view swings towards +x.
        let mut turn = Orbit { pitch: 0.0, ..Orbit::default() };
        turn.look(vec2(100.0, 0.0));
        assert!(turn.forward().x > 0.3, "{:?}", turn.forward());
        let before = turn.eye();
        turn.fly(0.0, 0.0, 2.0);
        let moved = turn.eye() - before;
        assert!((moved - turn.forward() * 2.0).length() < 1e-4);
        turn.fly(0.0, 3.0, 0.0);
        assert!((turn.eye().y - before.y - 3.0).abs() < 1e-3, "up is the world's");
    }

    #[test]
    fn aligning_looks_down_the_axis_and_lerp_takes_the_short_way() {
        let mut orbit = Orbit::default();
        orbit.align([1.0, 0.0, 0.0]);
        assert!((orbit.forward() - Vec3::new(-1.0, 0.0, 0.0)).length() < 1e-4);
        orbit.align([0.0, 1.0, 0.0]);
        assert!(orbit.forward().y < -0.99, "from above");
        let a = Orbit { yaw: 3.0, ..Orbit::default() };
        let b = Orbit { yaw: -3.0, ..Orbit::default() };
        let half = a.lerp(&b, 0.5);
        assert!(half.yaw.abs() > 3.0, "across pi, not through 0: {}", half.yaw);
        assert_eq!(a.lerp(&b, 1.0).target, b.target);
    }

    #[test]
    fn orthographic_rays_are_parallel_and_hit_their_pixel() {
        let orbit = Orbit { ortho: true, yaw: 0.4, ..Orbit::default() };
        let (_, a) = orbit.ray((10.0, 10.0));
        let (o, b) = orbit.ray((600.0, 300.0));
        assert!((Vec3::new(a[0], a[1], a[2]) - Vec3::new(b[0], b[1], b[2])).length() < 1e-5);
        let p = Vec3::new(o[0], o[1], o[2]) + Vec3::new(b[0], b[1], b[2]) * 30.0;
        let (x, y, _) = orbit.to_view(p.to_array()).unwrap();
        assert!((x - 600.0).abs() < 0.1 && (y - 300.0).abs() < 0.1, "{x} {y}");
    }

    #[test]
    fn picking_finds_the_nearest_sphere_under_the_cursor() {
        let orbit = Orbit::default();
        // Both straight ahead, the big one further along the same line.
        let spheres = [("far", [0.0, -4.0, -12.0], 3.0), ("near", [0.0, 0.0, 0.0], 0.5)];
        assert_eq!(orbit.pick((320.0, 180.0), spheres), Some("near"));
        // Off the near one (about 25 pixels across) but on the far one (49).
        assert_eq!(orbit.pick((355.0, 180.0), spheres), Some("far"));
        assert_eq!(orbit.pick((5.0, 5.0), spheres), None);
    }

    #[test]
    fn rays_go_from_the_eye_through_the_pixel() {
        let orbit = Orbit { target: [1.0, -2.0, 3.0], yaw: 0.7, ..Orbit::default() };
        let (origin, dir) = orbit.ray((320.0, 180.0));
        let eye = orbit.eye();
        assert!((Vec3::new(origin[0], origin[1], origin[2]) - eye).length() < 1e-4);
        let d = Vec3::new(dir[0], dir[1], dir[2]);
        assert!((d.length() - 1.0).abs() < 1e-4);
        // The view's centre: straight at the target.
        let at = eye + d * orbit.distance;
        assert!((at - Vec3::new(1.0, -2.0, 3.0)).length() < 1e-3, "{at:?}");
        // Off centre: a point along the ray lands back on that pixel.
        let (_, dir) = orbit.ray((100.0, 50.0));
        let p = eye + Vec3::new(dir[0], dir[1], dir[2]) * 7.0;
        let (x, y, _) = orbit.to_view(p.to_array()).unwrap();
        assert!((x - 100.0).abs() < 0.05 && (y - 50.0).abs() < 0.05, "{x} {y}");
    }

    #[test]
    fn zoom_keeps_the_world_point_under_the_cursor() {
        let mut view = SceneView::new((300.0, -50.0));
        let uv = vec2(0.3, 0.7);
        let point = |v: SceneView| {
            let size = v.size();
            (v.origin.0 + uv.x * size.0, v.origin.1 + uv.y * size.1)
        };
        let before = point(view);
        for factor in [2.0, 0.01, 1000.0] {
            view.zoom_at(factor, uv);
            let after = point(view);
            assert!((after.0 - before.0).abs() < 0.001);
            assert!((after.1 - before.1).abs() < 0.001);
        }
    }

    #[test]
    fn pan_uses_zoom_and_display_size() {
        let mut view = SceneView::new((100.0, 200.0));
        view.zoom = 0.5;
        view.pan(vec2(100.0, -50.0), Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 720.0)));
        assert_eq!(view.origin, (0.0, 250.0));
    }

    #[test]
    fn focus_centres_the_object_and_fits_its_bounds() {
        let mut view = SceneView::new((0.0, 0.0));
        view.focus((2000.0, 400.0, 500.0, 600.0));
        let size = view.size();
        assert!((view.origin.0 + size.0 / 2.0 - 2250.0).abs() < 0.001);
        assert!((view.origin.1 + size.1 / 2.0 - 700.0).abs() < 0.001);
        assert!(size.0 >= 500.0 && size.1 >= 600.0);
    }
}
