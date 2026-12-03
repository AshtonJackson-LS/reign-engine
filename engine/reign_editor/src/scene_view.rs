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
}

impl Default for Orbit {
    /// Where the scene's default 3D camera is: (0, 2, 6), looking at the
    /// origin.
    fn default() -> Self {
        Orbit { target: [0.0; 3], yaw: 0.0, pitch: (2.0f32).atan2(6.0), distance: 40f32.sqrt() }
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
        Camera3D {
            eye: self.eye(),
            target: self.target(),
            up: Vec3::Y,
            projection: Projection::Perspective { fov_y: 60f32.to_radians() },
            near: (self.distance * 0.01).clamp(0.01, 1.0),
            far: (self.distance * 100.0).max(1000.0),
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
        let back = self.back();
        let right = Vec3::Y.cross(back).normalize();
        let up = back.cross(right);
        // How many units the view spans top to bottom at the target.
        let span = 2.0 * self.distance * (30f32.to_radians()).tan();
        let per_point = span / image.height().max(1.0);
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
