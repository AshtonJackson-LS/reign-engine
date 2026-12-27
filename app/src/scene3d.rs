//! 3D in scenes: the components that place, draw, view and light meshes,
//! and how [`crate::view`] turns them into renderer calls.
//!
//! 3D space is right-handed with y up (unlike the 2D world, where y grows
//! downwards); one unit is [`Fx::ONE`]. Positions, rotations and scales are
//! fixed point, so they are game state like everything else and replay
//! exactly; only drawing turns them into floats.

use std::collections::BTreeMap;

use reign::assets::{AnimatorController, Handle, Material, Mesh, Texture};
use reign::core::{Fx, FxVec3};
use reign::render::{
    Camera3D as RenderCamera, Color, Mat4, PointLight3D, Projection, Spot, Sun, Vec3,
};
use reign::scene::{Component, ObjectId, Reflect, Rgba8, Scene};
use serde::{Deserialize, Serialize};

/// Where an object is in 3D: its position, its rotation in degrees about
/// x, y and z (applied z, then x, then y, as in Unity) and its scale. A
/// child's is relative to its nearest ancestor with one. Separate from the
/// object's 2D position, which 3D objects ignore.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct Transform3D {
    pub position: FxVec3,
    /// Degrees about each axis.
    pub rotation: FxVec3,
    pub scale: FxVec3,
}

impl Default for Transform3D {
    fn default() -> Self {
        Transform3D { position: FxVec3::ZERO, rotation: FxVec3::ZERO, scale: FxVec3::ONE }
    }
}

impl Transform3D {
    pub fn at(position: FxVec3) -> Self {
        Transform3D { position, ..Default::default() }
    }

    /// Object to parent space, for drawing.
    pub fn local_matrix(&self) -> Mat4 {
        let [rx, ry, rz] = self.rotation.to_f32().map(f32::to_radians);
        Mat4::transform(vec3(self.position), Vec3::new(rx, ry, rz), vec3(self.scale))
    }
}

fn vec3(v: FxVec3) -> Vec3 {
    let [x, y, z] = v.to_f32();
    Vec3::new(x, y, z)
}

/// The built-in shapes a [`MeshRenderer`] can draw, each centred on the
/// object.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Reflect)]
pub enum Shape {
    /// One unit on each side.
    #[default]
    Cube,
    /// One unit across.
    Sphere,
    /// A flat floor ten units square, facing up.
    Plane,
    /// A tuft of grass one unit tall, standing on the object: for
    /// [`crate::Foliage`].
    Grass,
}

impl Shape {
    pub fn mesh(self) -> reign::render::MeshData {
        use reign::render::MeshData;
        match self {
            Shape::Cube => MeshData::cube(1.0),
            Shape::Sphere => MeshData::sphere(0.5, 24, 16),
            Shape::Plane => MeshData::plane(10.0, 10.0),
            Shape::Grass => MeshData::grass(1.0),
        }
    }
}

/// Draws a mesh where the object's [`Transform3D`] puts it (at the origin
/// without one) with a material, lit by the scene's [`DirectionalLight`] and
/// [`Light3D`]s and seen through its [`Camera3D`]. The mesh is a `.obj`,
/// `.gltf` or `.glb` asset, or the built-in `shape` when `mesh` is empty; the material is a
/// `.material.ron` asset (URP-style Lit or Unlit), or a plain white Lit one
/// when empty. `color` multiplies the material's colour.
///
/// Meshes are layered by their object's 2D `z`, like sprites: anything at a
/// lower `z` (sprite or mesh) is behind them, anything at a higher `z` in
/// front, however far away it is in 3D. Meshes at the same `z` hide each
/// other by distance, and are drawn before any sprites at that `z`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct MeshRenderer {
    /// Drawn when `mesh` is empty.
    pub shape: Shape,
    /// A `.obj`, `.gltf`, `.glb` or `.fbx` model; empty draws `shape`.
    pub mesh: Handle<Mesh>,
    /// A `.material.ron`; empty is plain white Lit.
    pub material: Handle<Material>,
    /// A material for each of the mesh's submeshes (a `.obj`'s `usemtl`
    /// parts, or a glTF's primitives by material), in order; a submesh past the end, or with an empty one here,
    /// uses `material`.
    pub materials: Vec<Handle<Material>>,
    pub color: Rgba8,
    /// It throws a shadow from the [`DirectionalLight`] (opaque materials).
    pub cast_shadows: bool,
    /// Shadows darken it.
    pub receive_shadows: bool,
}

impl Default for MeshRenderer {
    fn default() -> Self {
        MeshRenderer {
            shape: Shape::Cube,
            mesh: Handle::NONE,
            material: Handle::NONE,
            materials: Vec::new(),
            color: Rgba8::WHITE,
            cast_shadows: true,
            receive_shadows: true,
        }
    }
}

/// Draws a [`MeshRenderer`] with less detail the less of the screen it
/// fills, like Unity's LOD Group: each level is used while the object's
/// bounding sphere fills at least `screen_percent` of the view's height
/// (the first that fits, most detailed first), and below the last level
/// it isn't seen at all (it still throws its shadow, at the last level).
/// A level's `mesh` replaces the renderer's; left empty, the renderer's
/// own mesh (or shape) is simplified to `detail` percent of its triangles,
/// on worker threads, keeping texture seams, material parts and flat
/// shading (the full mesh draws until it's ready). Only drawing changes:
/// the game never sees it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct LodGroup {
    pub levels: Vec<LodLevel>,
}

/// One [`LodGroup`] level.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Reflect)]
#[serde(default)]
pub struct LodLevel {
    /// The smallest share of the view's height it's used at, in percent.
    #[reflect(range(0, 100))]
    pub screen_percent: u8,
    /// A model for this level; empty simplifies the renderer's own.
    pub mesh: Handle<Mesh>,
    /// How much of the renderer's own mesh to keep when `mesh` is empty,
    /// in percent of its triangles.
    #[reflect(range(1, 100))]
    pub detail: u8,
}

impl Default for LodLevel {
    fn default() -> Self {
        LodLevel { screen_percent: 10, mesh: Handle::NONE, detail: 50 }
    }
}

impl Default for LodGroup {
    /// Unity's three levels, with simplified copies of the renderer's mesh
    /// and the object gone below 1% of the screen.
    fn default() -> Self {
        let level =
            |screen_percent, detail| LodLevel { screen_percent, detail, ..Default::default() };
        LodGroup { levels: vec![level(50, 100), level(15, 40), level(1, 15)] }
    }
}

impl LodGroup {
    /// The level to draw at a screen share (0 to 1); `None` past the last.
    pub fn level(&self, share: f32) -> Option<&LodLevel> {
        self.levels.iter().find(|l| share * 100.0 >= f32::from(l.screen_percent))
    }
}

/// Plays a rigged model's animation clips on the object's [`MeshRenderer`],
/// like Unity's Animator: `clip` names one of the model's animations (empty
/// plays the first). The clocks are game state, run on by the fixed tick,
/// so an animation replays exactly; the pose itself is only worked out
/// when the model is drawn. Without one, a rigged model stands in its rest
/// pose.
///
/// Scripts crossfade to another clip with `ctx.play_animation3d`. With a
/// `controller` (a `*.controller.ron` state machine) the controller picks
/// the clip instead, from parameters scripts set with
/// `ctx.set_anim_param3d` and `ctx.set_anim_trigger3d`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct Animator3D {
    /// The animation's name in the model; empty for its first.
    pub clip: String,
    /// Untick to hold the current pose.
    pub playing: bool,
    /// Starts again at the end; otherwise holds the last pose.
    pub looping: bool,
    /// Percent of the clip's own speed: 200 plays twice as fast.
    #[reflect(range(0, 400))]
    pub speed: u16,
    /// A state machine that chooses the clip; empty plays `clip`.
    pub controller: Handle<AnimatorController>,
    /// The controller's state now. State, not a setting.
    #[reflect(read_only)]
    pub state: String,
    /// How far into the clip it is, in hundredths of a tick. State, not a
    /// setting.
    #[serde(skip)]
    #[reflect(read_only)]
    pub time: u32,
    /// The controller's parameters, by name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    #[reflect(skip)]
    pub parameters: BTreeMap<String, i32>,
    /// The clip it's fading out of, while a crossfade lasts.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[reflect(skip)]
    pub fading: Option<Fade>,
    /// A second clip mixed in by the controller state's blend.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[reflect(skip)]
    pub blend: Option<Blended>,
}

/// A second clip blended over an [`Animator3D`]'s (or a [`Fade`]'s) own,
/// kept in step with it: the same fraction of the way through.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Blended {
    pub clip: String,
    /// Out of [`reign::assets::animator::WEIGHT_ONE`]: how much of this
    /// clip there is in the pose.
    pub weight: u16,
    /// Its clock, in hundredths of a tick.
    pub time: u32,
}

/// The clip an [`Animator3D`] is crossfading out of.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Fade {
    pub clip: String,
    /// Its clock, in hundredths of a tick: it plays on while it fades.
    pub time: u32,
    pub looping: bool,
    /// Percent of its own speed; 0 if it was paused.
    pub speed: u16,
    /// How far through the crossfade, and how long it lasts, in
    /// hundredths of a tick.
    pub elapsed: u32,
    pub length: u32,
    /// The second clip it was blending with, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blend: Option<Blended>,
}

impl Default for Animator3D {
    fn default() -> Self {
        Animator3D {
            clip: String::new(),
            playing: true,
            looping: true,
            speed: 100,
            controller: Handle::NONE,
            state: String::new(),
            time: 0,
            parameters: BTreeMap::new(),
            fading: None,
            blend: None,
        }
    }
}

/// Hundredths of a tick as seconds, for sampling clips (drawing only).
fn seconds(time: u32) -> f32 {
    time as f32 / 100.0 / reign::core::TICK_HZ as f32
}

impl Animator3D {
    /// Seconds into the clip.
    pub fn seconds(&self) -> f32 {
        seconds(self.time)
    }

    /// Switches to `clip` from the start, fading the one playing out over
    /// `fade` hundredths of a tick (0 cuts straight to it).
    pub fn crossfade(&mut self, clip: &str, looping: bool, speed: u16, fade: u32) {
        self.fading = (fade > 0).then(|| Fade {
            clip: std::mem::take(&mut self.clip),
            time: self.time,
            looping: self.looping,
            speed: if self.playing { self.speed } else { 0 },
            elapsed: 0,
            length: fade,
            blend: self.blend.clone(),
        });
        self.blend = None;
        self.clip = clip.to_owned();
        self.time = 0;
        self.looping = looping;
        self.speed = speed;
        self.playing = true;
    }
}

/// The skin matrices to draw a rigged `mesh` with on `id`: its
/// [`Animator3D`]'s pose (mid-crossfade, the two clips blended), or the
/// rest pose. `None` for a rigid mesh.
pub fn pose(scene: &Scene, id: ObjectId, mesh: &Mesh) -> Option<Vec<Mat4>> {
    let skeleton = mesh.skeleton.as_ref()?;
    let sample = |name: &str, time: u32, looping: bool| {
        let clip = if name.is_empty() {
            mesh.animations.first()
        } else {
            mesh.animations.iter().find(|c| c.name == name)
        };
        clip.map_or_else(|| skeleton.rest_pose(), |c| c.sample(skeleton, seconds(time), looping))
    };
    // A clip, with a second blended over it.
    let mixed = |name: &str, time: u32, looping: bool, blend: Option<&Blended>| {
        let own = sample(name, time, looping);
        match blend {
            Some(b) if b.weight > 0 => {
                let weight = f32::from(b.weight) / f32::from(reign::assets::animator::WEIGHT_ONE);
                reign::assets::blend_poses(&own, &sample(&b.clip, b.time, looping), weight)
            }
            _ => own,
        }
    };
    let locals = match scene.get::<Animator3D>(id) {
        None => skeleton.rest_pose(),
        Some(a) => {
            let now = mixed(&a.clip, a.time, a.looping, a.blend.as_ref());
            match &a.fading {
                Some(f) if f.length > 0 => {
                    let from = mixed(&f.clip, f.time, f.looping, f.blend.as_ref());
                    reign::assets::blend_poses(&from, &now, f.elapsed as f32 / f.length as f32)
                }
                _ => now,
            }
        }
    };
    Some(skeleton.skin_matrices(&locals).into_iter().map(|cols| Mat4 { cols }).collect())
}

/// Which way a [`Light3D`] shines.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Reflect)]
pub enum LightKind {
    /// Every way from the object, like a bulb.
    #[default]
    Point,
    /// In a cone down the object's -z, like a torch.
    Spot,
}

/// A light in 3D at the object's [`Transform3D`]: it lights meshes within
/// `range`, fading out towards it. A spot shines down the object's -z (the
/// way a [`Camera3D`] looks), full inside `inner_angle` and fading to dark
/// at `angle`. Like URP's point and spot lights; at most 32 a frame.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct Light3D {
    /// Untick to switch it off.
    pub on: bool,
    pub kind: LightKind,
    pub color: Rgba8,
    /// Above 1 lit surfaces can bloom.
    #[reflect(range(0, 100))]
    pub intensity: Fx,
    /// How far it reaches, in units.
    #[reflect(range(0, 1000))]
    pub range: Fx,
    /// A spot's whole cone, in degrees.
    #[reflect(range(1, 179))]
    pub angle: Fx,
    /// A spot's fully lit middle, in degrees.
    #[reflect(range(0, 179))]
    pub inner_angle: Fx,
    /// Meshes throw shadows from it. Lights share 16 shadow maps a frame,
    /// first come first served: a spot takes one, a point light six.
    pub shadows: bool,
}

impl Default for Light3D {
    fn default() -> Self {
        Light3D {
            on: true,
            kind: LightKind::Point,
            color: Rgba8::WHITE,
            intensity: Fx::ONE,
            range: Fx::from_px(10),
            angle: Fx::from_px(30),
            inner_angle: Fx::from_px(20),
            shadows: false,
        }
    }
}

/// Fixed point from an editor-side float, to the nearest 1/256.
fn fx(v: f32) -> Fx {
    Fx::from_raw((v * Fx::ONE.raw() as f32).round() as i32)
}

/// The turning part of a matrix, any scale divided out.
fn rotation_only(m: &Mat4) -> Mat4 {
    let mut r = Mat4::IDENTITY;
    for c in 0..3 {
        let v = Vec3::new(m.cols[c][0], m.cols[c][1], m.cols[c][2]).normalize();
        r.cols[c] = [v.x, v.y, v.z, 0.0];
    }
    r
}

/// Object to world space for what `id`'s [`Transform3D`] is relative to:
/// its nearest ancestor with one.
fn parent_matrix(scene: &Scene, id: ObjectId) -> Mat4 {
    scene.parent(id).map_or(Mat4::IDENTITY, |p| world_matrix(scene, p))
}

/// `start` moved by `offset` world units: the Scene view's move handles.
pub fn moved(scene: &Scene, id: ObjectId, start: &Transform3D, offset: [f32; 3]) -> Transform3D {
    let [x, y, z] = offset;
    let local = parent_matrix(scene, id)
        .inverse()
        .map_or(Vec3::new(x, y, z), |inv| inv.transform_vector(Vec3::new(x, y, z)));
    let delta = FxVec3::new(fx(local.x), fx(local.y), fx(local.z));
    Transform3D { position: start.position + delta, ..start.clone() }
}

/// `start` turned `radians` about the world `axis`: the Scene view's
/// rotate handles. The result is in degrees, as `Transform3D` keeps it.
pub fn turned(
    scene: &Scene,
    id: ObjectId,
    start: &Transform3D,
    axis: [f32; 3],
    radians: f32,
) -> Transform3D {
    let parent = rotation_only(&parent_matrix(scene, id));
    let [rx, ry, rz] = start.rotation.to_f32().map(f32::to_radians);
    let own = Mat4::rotation(Vec3::new(rx, ry, rz));
    let [ax, ay, az] = axis;
    let world = Mat4::rotation_about(Vec3::new(ax, ay, az), radians) * parent * own;
    // Back into the parent's space: a rotation's inverse is its transpose.
    let mut undo = Mat4::IDENTITY;
    for c in 0..3 {
        for r in 0..3 {
            undo.cols[c][r] = parent.cols[r][c];
        }
    }
    let angles = (undo * world).euler_angles();
    let deg = |v: f32| fx(v.to_degrees());
    Transform3D {
        rotation: FxVec3::new(deg(angles.x), deg(angles.y), deg(angles.z)),
        ..start.clone()
    }
}

/// The smallest scale (either way) the Scene view's scale handles leave on
/// an axis, so an object can't be squashed flat and lost.
pub const MIN_SCALE: f32 = 0.01;

/// `start` with its scale multiplied along its own x, y and z by `factors`:
/// the Scene view's scale handles. An axis whose factor is 1 is left
/// exactly as it was; any other keeps its sign and stays at least
/// [`MIN_SCALE`].
pub fn scaled(start: &Transform3D, factors: [f32; 3]) -> Transform3D {
    let from = [start.scale.x, start.scale.y, start.scale.z];
    let min = fx(MIN_SCALE).raw();
    let axis = |i: usize| {
        if factors[i] == 1.0 {
            return from[i];
        }
        let v = fx(from[i].to_f32() * factors[i]).raw();
        Fx::from_raw(if from[i].raw() < 0 { v.min(-min) } else { v.max(min) })
    };
    Transform3D { scale: FxVec3::new(axis(0), axis(1), axis(2)), ..start.clone() }
}

/// `id`'s own x, y and z axes in world space, length 1 each (the world's
/// where its scale squashes one flat): what the Scene view's Local handles
/// and scale handles follow.
pub fn world_axes(scene: &Scene, id: ObjectId) -> [[f32; 3]; 3] {
    let world = world_matrix(scene, id);
    let units = [Vec3::X, Vec3::Y, Vec3::Z];
    std::array::from_fn(|i| {
        let v = world.transform_vector(units[i]);
        if v.length() > 1e-6 { v.normalize().to_array() } else { units[i].to_array() }
    })
}

/// Triangles in a mesh's own space, for picking.
type Triangles = std::sync::Arc<Vec<[Vec3; 3]>>;

fn triangles(positions: impl Fn(u32) -> Option<Vec3>, indices: &[u32]) -> Triangles {
    let tris = indices
        .as_chunks::<3>()
        .0
        .iter()
        .filter_map(|&[a, b, c]| Some([positions(a)?, positions(b)?, positions(c)?]))
        .collect();
    std::sync::Arc::new(tris)
}

/// The triangles of what [`MeshRenderer`]s draw, kept between clicks: the
/// built-in shapes, and mesh assets by GUID until their version changes.
#[derive(Default)]
pub struct PickMeshes {
    shapes: std::collections::HashMap<Shape, Triangles>,
    assets: std::collections::HashMap<reign::assets::Guid, (u32, Triangles)>,
}

impl PickMeshes {
    /// What `m` draws, as [`crate::view`] does: its mesh asset, or its
    /// shape when it has none or the asset won't load.
    fn triangles(&mut self, m: &MeshRenderer, db: Option<&reign::assets::AssetDb>) -> Triangles {
        if !m.mesh.is_none()
            && let Some(db) = db
        {
            let guid = m.mesh.guid;
            let version = db.version(guid);
            if let Some((v, tris)) = self.assets.get(&guid)
                && *v == version
            {
                return tris.clone();
            }
            if let Ok(mesh) = db.load(m.mesh) {
                let at =
                    |i: u32| mesh.positions.get(i as usize).map(|&[x, y, z]| Vec3::new(x, y, z));
                let tris = triangles(at, &mesh.indices);
                self.assets.insert(guid, (version, tris.clone()));
                return tris;
            }
        }
        self.shapes
            .entry(m.shape)
            .or_insert_with(|| {
                let data = m.shape.mesh();
                triangles(|i| data.vertices.get(i as usize).map(|v| v.position), &data.indices)
            })
            .clone()
    }
}

/// How far along the ray from `origin` in direction `dir` it crosses the
/// triangle `a b c` (from either side), in lengths of `dir`. Möller–Trumbore.
fn ray_triangle(origin: Vec3, dir: Vec3, [a, b, c]: [Vec3; 3]) -> Option<f32> {
    let (e1, e2) = (b - a, c - a);
    let p = dir.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = origin - a;
    let u = s.dot(p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = dir.dot(q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = e2.dot(q) * inv;
    (t > 1e-6).then_some(t)
}

/// How wide, per unit away, an object without a mesh (a camera, a light)
/// is to a click at the least: about six pixels of the Scene view.
const MIN_PICK_SPREAD: f32 = 0.02;

/// The object a click along the ray from `origin` in direction `dir`
/// (world space) hits first: the nearest active one whose mesh it crosses,
/// or, for a 3D object without a mesh, passes close to (as
/// [`bounding_sphere`]'s small sphere, and never less than a few pixels
/// across).
pub fn pick(
    scene: &Scene,
    origin: [f32; 3],
    dir: [f32; 3],
    meshes: &mut PickMeshes,
    db: Option<&reign::assets::AssetDb>,
) -> Option<ObjectId> {
    let [ox, oy, oz] = origin;
    let [dx, dy, dz] = dir;
    let origin = Vec3::new(ox, oy, oz);
    let dir = Vec3::new(dx, dy, dz).normalize();
    let mut best: Option<(f32, ObjectId)> = None;
    let mut nearer = |t: f32, id: ObjectId| {
        if best.is_none_or(|(b, _)| t < b) {
            best = Some((t, id));
        }
    };
    for (id, m) in scene.iter::<MeshRenderer>() {
        let Some(inverse) = world_matrix(scene, id).inverse() else { continue };
        // In the object's own space the ray's length scales too, so `t`
        // stays a world distance.
        let (o, d) = (inverse.transform_point(origin), inverse.transform_vector(dir));
        let tris = meshes.triangles(m, db);
        if let Some(t) =
            tris.iter().filter_map(|&tri| ray_triangle(o, d, tri)).min_by(f32::total_cmp)
        {
            nearer(t, id);
        }
    }
    for (id, _) in scene.iter::<Transform3D>() {
        if scene.has::<MeshRenderer>(id) {
            continue;
        }
        let Some(([cx, cy, cz], radius)) = bounding_sphere(scene, id) else { continue };
        let to = Vec3::new(cx, cy, cz) - origin;
        let t = to.dot(dir);
        if t > 0.0 && (to - dir * t).length() <= radius.max(t * MIN_PICK_SPREAD) {
            nearer(t, id);
        }
    }
    best.map(|(_, id)| id)
}

/// The scene's environment, like URP's Lighting > Environment: a gradient
/// from `ground` through `horizon` to `sky` that lights every mesh where no
/// light reaches directly (instead of the [`DirectionalLight`]'s flat
/// ambient) and that smooth surfaces reflect. With `draw_sky` it's also
/// drawn behind everything, with the sun's disc. The first active one
/// counts.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct Environment3D {
    pub sky: Rgba8,
    pub horizon: Rgba8,
    pub ground: Rgba8,
    /// Multiplies all three colours.
    #[reflect(range(0, 8))]
    pub intensity: Fx,
    /// How strongly surfaces reflect it, 0..1.
    #[reflect(range(0, 1))]
    pub reflections: Fx,
    /// Draws it as the background, behind all 2D and 3D.
    pub draw_sky: bool,
    /// The sun's disc in the sky, its radius in degrees; 0 for none.
    #[reflect(range(0, 20))]
    pub sun_size: Fx,
    /// A panorama to use instead of the three colours: an equirectangular
    /// image (twice as wide as it's tall, -z in the middle, up at the top).
    /// It's the sky, what surfaces reflect, and, blurred, the light.
    pub panorama: Handle<Texture>,
    /// Haze that thickens with distance from the camera (the sky isn't
    /// fogged), like URP's Environment fog.
    pub fog: FogKind,
    pub fog_color: Rgba8,
    /// Where linear fog starts and ends, in units from the camera.
    #[reflect(range(0, 10000))]
    pub fog_start: Fx,
    #[reflect(range(0, 10000))]
    pub fog_end: Fx,
    /// How thick exponential fog is, per unit.
    #[reflect(range(0, 1))]
    pub fog_density: Fx,
    /// Screen-space ambient occlusion, like URP's renderer feature:
    /// creases, corners and the ground round objects darken where nearby
    /// meshes shut out the light. Worked out from depth, so it costs a
    /// little each frame.
    pub ambient_occlusion: bool,
    /// How dark fully shut-in places get: 0 none, 1 black.
    #[reflect(range(0, 4))]
    pub ao_intensity: Fx,
    /// How far round a point other surfaces shade it, in units.
    #[reflect(range(0, 5))]
    pub ao_radius: Fx,
    /// Fog that lies low and thins with height, like HDRP's Fog: valleys
    /// and distant low ground fill with haze, hilltops and the sky above
    /// stay clear, and it glows towards the sun. It has the fog's colour
    /// and `fog_density` (at `fog_height` and below), and fogs the sky.
    pub height_fog: bool,
    /// Where height fog starts thinning, in world y.
    #[reflect(range(-1000, 1000))]
    pub fog_height: Fx,
    /// How fast height fog thins above `fog_height`: it's a third as thick
    /// every `1 / fog_falloff` units up.
    #[reflect(range(0, 4))]
    pub fog_falloff: Fx,
    /// How much fog brightens towards the sun (forward scattering): 0
    /// evenly, near 1 a tight glow round it.
    #[reflect(range(0, 1))]
    pub fog_anisotropy: Fx,
    /// Volumetric fog, like HDRP's: height fog near the camera is lit
    /// through the sun's shadows, so light falls in shafts between trees
    /// and pillars. [`crate::FogVolume3D`]s are always drawn this way.
    /// Costs a pass at part resolution while there's fog to draw.
    pub volumetric_fog: bool,
    pub volumetric_quality: crate::fog3d::VolumetricQuality,
    /// How far from the camera volumetric fog reaches, in units; height
    /// fog further off has no shafts.
    #[reflect(range(1, 1000))]
    pub volumetric_distance: Fx,
}

/// How an [`Environment3D`]'s fog thickens with distance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Reflect)]
pub enum FogKind {
    #[default]
    Off,
    /// None before `fog_start`, all fog by `fog_end`.
    Linear,
    /// Thickens quickly, then slowly: `fog_density`.
    Exponential,
    /// Clear near the camera, then closing in: `fog_density`.
    ExponentialSquared,
}

impl Default for Environment3D {
    fn default() -> Self {
        let env = reign::render::Environment::default();
        Environment3D {
            sky: rgba8(env.sky),
            horizon: rgba8(env.horizon),
            ground: rgba8(env.ground),
            intensity: Fx::ONE,
            reflections: Fx::ONE,
            draw_sky: true,
            sun_size: Fx::from_subpx(1, 128),
            panorama: Handle::NONE,
            fog: FogKind::Off,
            fog_color: Rgba8::rgb(150, 160, 175),
            fog_start: Fx::from_px(10),
            fog_end: Fx::from_px(60),
            fog_density: Fx::from_subpx(0, 5),
            ambient_occlusion: false,
            ao_intensity: Fx::ONE,
            ao_radius: Fx::from_subpx(0, 128),
            height_fog: false,
            fog_height: Fx::ZERO,
            fog_falloff: Fx::from_subpx(0, 64),
            fog_anisotropy: Fx::from_subpx(0, 128),
            volumetric_fog: false,
            volumetric_quality: crate::fog3d::VolumetricQuality::Medium,
            volumetric_distance: Fx::from_px(64),
        }
    }
}

/// The renderer's environment from the scene's first [`Environment3D`].
pub fn scene_environment(scene: &Scene) -> Option<reign::render::Environment> {
    let (_, e) = scene.iter::<Environment3D>().next()?;
    Some(reign::render::Environment {
        sky: color(e.sky),
        horizon: color(e.horizon),
        ground: color(e.ground),
        intensity: e.intensity.to_f32(),
        reflections: e.reflections.to_f32(),
        sun_size: e.sun_size.to_f32(),
        // A panorama texture needs the renderer; the caller fills it in.
        panorama: None,
        fog: {
            use reign::render::{DistanceFog, FogMode};
            let density = e.fog_density.to_f32();
            let mode = match e.fog {
                FogKind::Off => None,
                FogKind::Linear => {
                    Some(FogMode::Linear { start: e.fog_start.to_f32(), end: e.fog_end.to_f32() })
                }
                FogKind::Exponential => Some(FogMode::Exponential { density }),
                FogKind::ExponentialSquared => Some(FogMode::ExponentialSquared { density }),
            };
            mode.map(|mode| DistanceFog { color: color(e.fog_color), mode })
        },
        ambient_occlusion: e.ambient_occlusion.then(|| reign::render::AmbientOcclusion {
            intensity: e.ao_intensity.to_f32(),
            radius: e.ao_radius.to_f32(),
        }),
        // Filled in from the scene's `Clouds` and `DayNightCycle` when
        // drawing.
        clouds: None,
        celestial: None,
        height_fog: crate::fog3d::height_fog(e),
    })
}

/// A reflection probe, like URP's: a capture of everything round the
/// object's [`Transform3D`] position (the sky, and every opaque mesh lit),
/// which shiny surfaces inside its box reflect instead of the environment.
/// It's captured when it first appears and when its settings change (and,
/// while the scene is stopped in the editor, whenever the 3D scene does),
/// or every frame with `realtime`. At most four are used, the first four.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct ReflectionProbe3D {
    /// The box it affects, in units, centred on the object.
    pub size: FxVec3,
    /// Reflects as if from the box's walls, so a room's walls show in the
    /// right place on a shiny floor; off, as if from infinitely far away.
    pub box_projection: bool,
    /// Multiplies what it reflects.
    #[reflect(range(0, 8))]
    pub intensity: Fx,
    /// How far inside the box it fades in, in units.
    #[reflect(range(0, 100))]
    pub blend_distance: Fx,
    /// Captured again every frame, so moving things show (costly).
    pub realtime: bool,
}

impl Default for ReflectionProbe3D {
    fn default() -> Self {
        ReflectionProbe3D {
            size: FxVec3::from_units(10, 10, 10),
            box_projection: false,
            intensity: Fx::ONE,
            blend_distance: Fx::ONE,
            realtime: false,
        }
    }
}

/// The renderer's probe for the [`ReflectionProbe3D`] on `id`: its box is
/// in world space, taking its position (not its rotation or scale) from the
/// object.
pub fn render_probe(
    scene: &Scene,
    id: ObjectId,
    probe: &ReflectionProbe3D,
) -> reign::render::ReflectionProbe {
    let [x, y, z] = probe.size.to_f32();
    reign::render::ReflectionProbe {
        position: world_matrix(scene, id).transform_point(Vec3::ZERO),
        half_extents: Vec3::new(x.abs(), y.abs(), z.abs()) * 0.5,
        box_projection: probe.box_projection,
        intensity: probe.intensity.to_f32(),
        blend_distance: probe.blend_distance.to_f32(),
        realtime: probe.realtime,
    }
}

/// The renderer's light for the [`Light3D`] on `id`.
pub fn render_light(scene: &Scene, id: ObjectId, light: &Light3D) -> PointLight3D {
    let world = world_matrix(scene, id);
    let spot = (light.kind == LightKind::Spot).then(|| {
        let outer = light.angle.to_f32().clamp(1.0, 179.0) * 0.5;
        let inner = (light.inner_angle.to_f32() * 0.5).clamp(0.0, outer);
        Spot {
            direction: world.transform_vector(-Vec3::Z).normalize(),
            inner_angle: inner.to_radians(),
            outer_angle: outer.to_radians(),
        }
    });
    PointLight3D {
        position: world.transform_point(Vec3::ZERO),
        color: color(light.color),
        intensity: light.intensity.to_f32(),
        range: light.range.to_f32(),
        spot,
        shadows: light.shadows,
    }
}

/// The renderer's copy of a mesh asset.
pub fn mesh_data(mesh: &Mesh) -> reign::render::MeshData {
    use reign::render::{MeshData, Vertex3D};
    let vertices = mesh
        .positions
        .iter()
        .enumerate()
        .map(|(i, &[x, y, z])| {
            let [nx, ny, nz] = mesh.normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]);
            let uv = mesh.uvs.get(i).copied().unwrap_or([0.0, 0.0]);
            Vertex3D::new(Vec3::new(x, y, z), Vec3::new(nx, ny, nz), uv)
        })
        .collect();
    let submeshes = mesh.submeshes.iter().map(|s| s.start..s.start + s.count).collect();
    let skin = mesh.joints.iter().copied().zip(mesh.weights.iter().copied()).collect();
    MeshData { vertices, indices: mesh.indices.clone(), submeshes, skin }
}

/// The renderer's material for a material asset, with its textures already
/// loaded: `base` as colour, `normal` as data.
pub fn mesh_material(m: &Material, maps: MaterialMaps) -> reign::render::MeshMaterial {
    use reign::assets::{MaterialShader, MetallicChannels, Surface};
    use reign::render::{MeshMaterial, MeshShader};
    let [r, g, b, a] = m.base_color;
    let [er, eg, eb] = m.emission;
    MeshMaterial {
        shader: match m.shader {
            MaterialShader::Lit => MeshShader::Lit,
            MaterialShader::Unlit => MeshShader::Unlit,
        },
        base_color: Color::rgba8(r, g, b, a),
        base_map: maps.base,
        normal_map: maps.normal,
        normal_strength: 1.0,
        metallic: m.metallic,
        smoothness: m.smoothness,
        emission: Color::rgb8(er, eg, eb),
        emission_intensity: m.emission_intensity,
        alpha_clip: m.alpha_clip,
        tiling: m.tiling,
        offset: m.offset,
        double_sided: m.double_sided,
        transparent: m.surface == Surface::Transparent,
        additive: false,
        pixelated: false,
        metallic_map: maps.metallic,
        metallic_channels: match m.metallic_channels {
            MetallicChannels::Urp => reign::render::MetallicChannels::Urp,
            MetallicChannels::Gltf => reign::render::MetallicChannels::Gltf,
        },
        occlusion_map: maps.occlusion,
        occlusion_strength: m.occlusion_strength,
        emission_map: maps.emission,
    }
}

/// A material's textures, already in the renderer: base and emission as
/// colour, the rest as data.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MaterialMaps {
    pub base: Option<reign::render::TextureId>,
    pub normal: Option<reign::render::TextureId>,
    pub metallic: Option<reign::render::TextureId>,
    pub occlusion: Option<reign::render::TextureId>,
    pub emission: Option<reign::render::TextureId>,
}

/// Where 3D is seen from: the object's [`Transform3D`] places and turns it,
/// looking down its -z. The highest-priority active one is used; with none,
/// a camera at (0, 2, 6) looks at the origin.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct Camera3D {
    /// Higher priorities win. Equal priorities use the lowest object ID.
    pub priority: i32,
    /// Name of an active object to keep looking at, by its [`Transform3D`].
    /// Empty looks the way the camera's rotation points.
    pub look_at: String,
    /// Untick for perspective; tick for no foreshortening (isometric,
    /// side-on 2.5D).
    pub orthographic: bool,
    /// Vertical field of view in degrees, for perspective.
    #[reflect(range(1, 179))]
    pub fov: Fx,
    /// How many units the view shows top to bottom, for orthographic.
    #[reflect(range(0, 1000))]
    pub size: Fx,
    /// Nothing nearer than this is drawn.
    #[reflect(range(0, 100))]
    pub near: Fx,
    /// Nothing further than this is drawn.
    #[reflect(range(1, 100000))]
    pub far: Fx,
    /// Smooths the edges of meshes (4x multisampling).
    pub antialiasing: bool,
    /// Draws meshes at the world's own resolution, one texel per world
    /// pixel, so 3D sits with 1x pixel art. Not antialiased.
    pub pixelated: bool,
    /// Draws the world at this percent of the window's size and enlarges it
    /// to fit, which is faster; the UI stays sharp.
    #[reflect(range(25, 100))]
    pub render_scale: i32,
}

impl Default for Camera3D {
    fn default() -> Self {
        Camera3D {
            priority: 0,
            look_at: String::new(),
            orthographic: false,
            fov: Fx::from_px(60),
            size: Fx::from_px(10),
            near: Fx::from_subpx(0, 26),
            far: Fx::from_px(500),
            antialiasing: true,
            pixelated: false,
            render_scale: 100,
        }
    }
}

/// Sunlight for every mesh in the scene: parallel light travelling along
/// `direction`, plus an `ambient` fill that faces turned away still get.
/// The first active one counts; without one, a soft white sun shines down
/// from above and behind the default camera.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct DirectionalLight {
    /// The way the light travels, from the sun into the scene: (0, -1, 0)
    /// shines straight down. Its length doesn't matter.
    pub direction: FxVec3,
    pub color: Rgba8,
    /// Above 1 lit faces can bloom.
    #[reflect(range(0, 8))]
    pub intensity: Fx,
    pub ambient: Rgba8,
    /// Meshes throw shadows from it.
    pub shadows: bool,
    /// How dark shadows are: 0 none, 1 only ambient.
    #[reflect(range(0, 1))]
    pub shadow_strength: Fx,
    /// How far ahead of the camera shadows reach, in units. Smaller is
    /// sharper.
    #[reflect(range(1, 1000))]
    pub shadow_distance: Fx,
}

impl Default for DirectionalLight {
    fn default() -> Self {
        let sun = Sun::default();
        DirectionalLight {
            direction: FxVec3::new(
                Fx::from_subpx(0, -102),
                Fx::from_px(-1),
                Fx::from_subpx(0, -128),
            ),
            color: rgba8(sun.color),
            intensity: Fx::ONE,
            ambient: rgba8(sun.ambient),
            shadows: true,
            shadow_strength: Fx::ONE,
            shadow_distance: Fx::from_px(30),
        }
    }
}

fn rgba8(c: Color) -> Rgba8 {
    let byte = |v: f32| (v * 255.0).round() as u8;
    Rgba8::rgba(byte(c.r), byte(c.g), byte(c.b), byte(c.a))
}

pub(crate) fn color(c: Rgba8) -> Color {
    Color::rgba8(c.r, c.g, c.b, c.a)
}

/// Object to 3D world space: its [`Transform3D`] inside those of its
/// ancestors that have one.
pub fn world_matrix(scene: &Scene, id: ObjectId) -> Mat4 {
    let mut m = scene.get::<Transform3D>(id).map_or(Mat4::IDENTITY, Transform3D::local_matrix);
    let mut at = scene.parent(id);
    while let Some(p) = at {
        if let Some(t) = scene.get::<Transform3D>(p) {
            m = t.local_matrix() * m;
        }
        at = scene.parent(p);
    }
    m
}

/// The camera 3D is drawn through: the scene's highest-priority
/// [`Camera3D`], or the default view.
pub fn scene_camera(scene: &Scene) -> RenderCamera {
    scene
        .iter::<Camera3D>()
        .filter(|(id, _)| crate::seat::is_local_view(scene, *id))
        .min_by_key(|(id, c)| (std::cmp::Reverse(c.priority), *id))
        .map_or_else(RenderCamera::default, |(id, camera)| object_camera(scene, id, camera))
}

/// What the [`Camera3D`] on `id` sees, wherever its object and `look_at`
/// put it.
pub fn object_camera(scene: &Scene, id: ObjectId, camera: &Camera3D) -> RenderCamera {
    let world = world_matrix(scene, id);
    let eye = world.transform_point(Vec3::ZERO);
    let up = world.transform_vector(Vec3::Y).normalize();
    let ahead = eye + world.transform_vector(-Vec3::Z);
    let target = if camera.look_at.is_empty() {
        ahead
    } else {
        scene
            .ids()
            .find(|&o| scene.is_active(o) && scene.name(o) == Some(camera.look_at.as_str()))
            .map_or(ahead, |o| world_matrix(scene, o).transform_point(Vec3::ZERO))
    };
    let projection = if camera.orthographic {
        Projection::Orthographic { height: camera.size.to_f32().max(0.001) }
    } else {
        Projection::Perspective { fov_y: camera.fov.to_f32().clamp(1.0, 179.0).to_radians() }
    };
    let near = camera.near.to_f32().max(0.001);
    RenderCamera {
        eye,
        target,
        // Looking straight along `up` leaves no way to tell which way is up.
        up: if (target - eye).normalize().cross(up).length() < 1e-4 { Vec3::Z } else { up },
        projection,
        near,
        far: camera.far.to_f32().max(near + 0.001),
    }
}

/// How meshes are drawn: (antialiased, pixelated, render scale), from the
/// scene's highest-priority [`Camera3D`], or the defaults.
pub fn scene_quality(scene: &Scene) -> (bool, bool, u32) {
    scene
        .iter::<Camera3D>()
        .filter(|(id, _)| crate::seat::is_local_view(scene, *id))
        .min_by_key(|(id, c)| (std::cmp::Reverse(c.priority), *id))
        .map_or((true, false, 100), |(_, c)| {
            (c.antialiasing, c.pixelated, c.render_scale.clamp(25, 100) as u32)
        })
}

/// The light meshes are shaded by: the scene's first [`DirectionalLight`],
/// or the default sun.
pub fn scene_sun(scene: &Scene) -> Sun {
    let Some((_, light)) = scene.iter::<DirectionalLight>().next() else {
        return Sun::default();
    };
    Sun {
        direction: vec3(light.direction),
        color: color(light.color),
        intensity: light.intensity.to_f32(),
        ambient: color(light.ambient),
        shadows: reign::render::Shadows {
            enabled: light.shadows,
            strength: light.shadow_strength.to_f32(),
            distance: light.shadow_distance.to_f32(),
            ..Default::default()
        },
    }
}

/// What GameObject > 3D Object makes.
pub const CREATE_ITEMS: [&str; 24] = [
    "3D Object/Cube",
    "3D Object/Sphere",
    "3D Object/Plane",
    "3D Object/Camera",
    "3D Object/Directional Light",
    "3D Object/Point Light",
    "3D Object/Spot Light",
    "3D Object/Environment",
    "3D Object/Reflection Probe",
    "3D Object/Terrain",
    "3D Object/Grass",
    "3D Object/Sky/Day and Night",
    "3D Object/Physics/Crate",
    "3D Object/Physics/Ball",
    "3D Object/Physics/Floor",
    "3D Object/Effects/Particle System",
    "3D Object/Effects/Wind Zone",
    "3D Object/Effects/Fog Volume",
    "3D Object/Effects/Post Process",
    "3D Object/Ocean",
    "3D Object/Physics/Floating Crate",
    "3D Object/Physics/Hinged Door",
    "3D Object/Character/Third Person Player",
    "3D Object/Effects/Decal",
];

/// Makes one of [`CREATE_ITEMS`] (under `parent`, if given), or `None` for
/// any other item.
pub fn create(scene: &mut Scene, item: &str, parent: Option<ObjectId>) -> Option<ObjectId> {
    let path = item.strip_prefix("3D Object/")?;
    if path.contains('/') || matches!(path, "Terrain" | "Grass" | "Ocean") {
        return create_more(scene, path, parent);
    }
    let name = path;
    let shape = match name {
        "Cube" => Some(Shape::Cube),
        "Sphere" => Some(Shape::Sphere),
        "Plane" => Some(Shape::Plane),
        "Camera" | "Directional Light" | "Point Light" | "Spot Light" | "Environment"
        | "Reflection Probe" => None,
        _ => return None,
    };
    let id = match parent {
        Some(p) => scene.spawn_child(p, name),
        None => scene.spawn(name),
    };
    match (shape, name) {
        (Some(shape), _) => {
            // Sitting on the origin's floor rather than half through it.
            let lift = if shape == Shape::Plane { Fx::ZERO } else { Fx::from_subpx(0, 128) };
            scene.insert(id, Transform3D::at(FxVec3::new(Fx::ZERO, lift, Fx::ZERO)));
            scene.insert(id, MeshRenderer { shape, ..Default::default() });
        }
        (None, "Camera") => {
            // Where the default view is, looking down at the origin.
            let rotation = FxVec3::new(Fx::from_subpx(-18, -112), Fx::ZERO, Fx::ZERO);
            let position = FxVec3::from_units(0, 2, 6);
            scene.insert(id, Transform3D { position, rotation, ..Default::default() });
            scene.insert(id, Camera3D::default());
        }
        (None, "Reflection Probe") => {
            scene.insert(id, Transform3D::at(FxVec3::from_units(0, 1, 0)));
            scene.insert(id, ReflectionProbe3D::default());
        }
        (None, "Environment") => {
            scene.insert(id, Environment3D::default());
        }
        (None, "Point Light") => {
            scene.insert(id, Transform3D::at(FxVec3::from_units(0, 2, 0)));
            scene.insert(id, Light3D::default());
        }
        (None, "Spot Light") => {
            // Above the origin, pointing straight down.
            let rotation = FxVec3::from_units(-90, 0, 0);
            let position = FxVec3::from_units(0, 4, 0);
            scene.insert(id, Transform3D { position, rotation, ..Default::default() });
            scene.insert(id, Light3D { kind: LightKind::Spot, ..Default::default() });
        }
        _ => {
            scene.insert(id, DirectionalLight::default());
        }
    }
    Some(id)
}

/// The newer [`CREATE_ITEMS`]: terrain, grass, the sky, physics objects and
/// effects, set up ready to use. `path` is the item past `3D Object/`; the
/// object is named by its last part.
fn create_more(scene: &mut Scene, path: &str, parent: Option<ObjectId>) -> Option<ObjectId> {
    use crate::physics3d::{BoxCollider3D, Rigidbody3D, SphereCollider3D};
    let name = path.rsplit('/').next().unwrap_or(path);
    let known = [
        "Terrain",
        "Grass",
        "Sky/Day and Night",
        "Physics/Crate",
        "Physics/Ball",
        "Physics/Floor",
        "Effects/Particle System",
        "Effects/Wind Zone",
        "Effects/Fog Volume",
        "Effects/Post Process",
        "Ocean",
        "Physics/Floating Crate",
        "Physics/Hinged Door",
        "Effects/Decal",
        "Character/Third Person Player",
    ];
    if !known.contains(&path) {
        return None;
    }
    let id = match parent {
        Some(p) => scene.spawn_child(p, name),
        None => scene.spawn(name),
    };
    let half = Fx::from_subpx(0, 128);
    match path {
        "Terrain" => {
            scene.insert(id, Transform3D::default());
            scene.insert(id, crate::terrain::Terrain3D::default());
        }
        "Grass" => {
            // Standing on whatever ground is below it.
            scene.insert(id, Transform3D::default());
            let grass = crate::foliage::Foliage { snap_to_ground: true, ..Default::default() };
            scene.insert(id, grass);
        }
        "Sky/Day and Night" => {
            // The sun, the sky and the clouds, with the clock running.
            scene.insert(id, DirectionalLight::default());
            scene.insert(id, Environment3D::default());
            scene.insert(id, crate::daynight::DayNightCycle::default());
            scene.insert(id, crate::clouds::Clouds::default());
        }
        "Physics/Crate" => {
            scene.insert(id, Transform3D::at(FxVec3::new(Fx::ZERO, Fx::from_px(3), Fx::ZERO)));
            scene.insert(id, MeshRenderer::default());
            scene.insert(id, BoxCollider3D::default());
            // Tumbles and rolls: turned by what it hits.
            scene.insert(id, Rigidbody3D::turning());
        }
        "Physics/Ball" => {
            scene.insert(id, Transform3D::at(FxVec3::new(Fx::ZERO, Fx::from_px(3), Fx::ZERO)));
            scene.insert(id, MeshRenderer { shape: Shape::Sphere, ..Default::default() });
            scene.insert(id, SphereCollider3D::default());
            // Tumbles and rolls: turned by what it hits.
            scene.insert(id, Rigidbody3D::turning());
        }
        "Physics/Floor" => {
            // A plane whose box collider's top is the plane itself.
            scene.insert(id, Transform3D::default());
            scene.insert(id, MeshRenderer { shape: Shape::Plane, ..Default::default() });
            let size = FxVec3::new(Fx::from_px(10), Fx::ONE, Fx::from_px(10));
            let offset = FxVec3::new(Fx::ZERO, -half, Fx::ZERO);
            // No Rigidbody3D: a collider on its own never moves.
            scene.insert(id, BoxCollider3D { size, offset, ..Default::default() });
        }
        "Effects/Particle System" => {
            scene.insert(id, Transform3D::default());
            scene.insert(id, crate::particles3d::ParticleSystem3D::default());
        }
        "Effects/Wind Zone" => {
            scene.insert(id, Transform3D::default());
            scene.insert(id, crate::wind::WindZone::default());
        }
        "Ocean" => {
            // Sea level at the object's height.
            scene.insert(id, Transform3D::default());
            scene.insert(id, crate::ocean::Ocean3D::default());
        }
        "Physics/Floating Crate" => {
            scene.insert(id, Transform3D::at(FxVec3::new(Fx::ZERO, Fx::from_px(2), Fx::ZERO)));
            let brown = Rgba8::rgb(150, 100, 60);
            scene.insert(id, MeshRenderer { color: brown, ..Default::default() });
            scene.insert(id, BoxCollider3D::default());
            // Tumbles and rolls: turned by what it hits.
            scene.insert(id, Rigidbody3D::turning());
            scene.insert(id, crate::ocean::Buoyancy3D::default());
        }
        "Physics/Hinged Door" => {
            // A door hinged on its left edge to the world, about y, that
            // swings up to 90 degrees either way. Clear of the floor, so it
            // doesn't drag.
            let at = FxVec3::new(Fx::ZERO, Fx::from_subpx(1, 32), Fx::ZERO);
            let size = FxVec3::new(Fx::ONE, Fx::from_px(2), Fx::from_raw(26));
            let brown = Rgba8::rgb(150, 100, 60);
            scene.insert(id, MeshRenderer { color: brown, ..Default::default() });
            scene.insert(id, Transform3D { scale: size, ..Transform3D::at(at) });
            scene.insert(id, BoxCollider3D::default());
            scene.insert(id, Rigidbody3D::turning());
            let mut joint = crate::physics3d::Joint3D::new(crate::physics3d::JointKind::Hinge, "");
            joint.anchor = FxVec3::new(-half, Fx::ZERO, Fx::ZERO);
            joint.axis = FxVec3::new(Fx::ZERO, Fx::ONE, Fx::ZERO);
            joint.use_limits = true;
            scene.insert(id, joint);
        }
        "Character/Third Person Player" => {
            create_player(scene, id, parent);
        }
        "Effects/Fog Volume" => {
            scene.insert(id, Transform3D::at(FxVec3::new(Fx::ZERO, Fx::ONE, Fx::ZERO)));
            scene.insert(id, crate::fog3d::FogVolume3D::default());
        }
        "Effects/Decal" => {
            // On the floor at the origin, projecting straight down.
            let rotation = FxVec3::from_units(-90, 0, 0);
            scene.insert(id, Transform3D { rotation, ..Transform3D::default() });
            scene.insert(id, crate::decal::Decal3D::default());
        }
        _ => {
            scene.insert(id, PostProcess::default());
        }
    }
    Some(id)
}

/// A walking player: a [`crate::CharacterController3D`] with its feet at
/// the object, a [`crate::PlayerController3D`], a body (a stretched
/// sphere, with a nose showing which way it faces) and its own camera
/// beside it, which the controller moves.
fn create_player(scene: &mut Scene, id: ObjectId, parent: Option<ObjectId>) {
    use crate::physics3d::{CharacterController3D, PlayerController3D};
    scene.insert(id, Transform3D::default());
    let centre = FxVec3::new(Fx::ZERO, Fx::ONE, Fx::ZERO);
    scene.insert(id, CharacterController3D { center: centre, ..Default::default() });
    let player = PlayerController3D::default();
    let camera_name = player.camera.clone();
    scene.insert(id, player);
    let body = scene.spawn_child(id, "Body");
    let tall = FxVec3::new(Fx::ONE, Fx::from_px(2), Fx::ONE);
    scene.insert(body, Transform3D { scale: tall, ..Transform3D::at(centre) });
    let blue = Rgba8::rgb(70, 130, 220);
    scene.insert(body, MeshRenderer { shape: Shape::Sphere, color: blue, ..Default::default() });
    let nose = scene.spawn_child(id, "Nose");
    let at = FxVec3::new(Fx::ZERO, Fx::from_subpx(1, 128), Fx::from_subpx(0, -115));
    let size = FxVec3::new(Fx::from_raw(77), Fx::from_raw(51), Fx::from_raw(77));
    scene.insert(nose, Transform3D { scale: size, ..Transform3D::at(at) });
    scene.insert(nose, MeshRenderer { color: Rgba8::rgb(240, 200, 80), ..Default::default() });
    let camera = match parent {
        Some(p) => scene.spawn_child(p, camera_name),
        None => scene.spawn(camera_name),
    };
    // Behind and above, where the controller puts it on the first tick;
    // a higher priority than a scene's Main Camera.
    let rotation = FxVec3::new(Fx::from_px(-11), Fx::ZERO, Fx::ZERO);
    let position = FxVec3::new(Fx::ZERO, Fx::from_subpx(2, 128), Fx::from_px(5));
    scene.insert(camera, Transform3D { position, rotation, ..Default::default() });
    scene.insert(camera, Camera3D { priority: 10, ..Default::default() });
}

/// A sphere round what `id` draws in 3D (its centre and radius), or `None`
/// if it has neither a [`Transform3D`] nor a [`MeshRenderer`]: what the
/// Scene view clicks and focuses on.
pub fn bounding_sphere(scene: &Scene, id: ObjectId) -> Option<([f32; 3], f32)> {
    let mesh = scene.get::<MeshRenderer>(id);
    if mesh.is_none() && scene.get::<Transform3D>(id).is_none() {
        return None;
    }
    let world = world_matrix(scene, id);
    let centre = world.transform_point(Vec3::ZERO);
    let stretch = [Vec3::X, Vec3::Y, Vec3::Z]
        .map(|axis| world.transform_vector(axis).length())
        .into_iter()
        .fold(0.0, f32::max);
    let radius = match mesh.map(|m| m.shape) {
        Some(Shape::Cube) => 3f32.sqrt() / 2.0,
        Some(Shape::Sphere) => 0.5,
        Some(Shape::Plane) => 50f32.sqrt(),
        Some(Shape::Grass) => 0.6,
        // A camera or an empty: small, but there to click.
        None => 0.25,
    };
    Some((centre.to_array(), radius * stretch))
}

/// The box round what `id` draws, in its own space (min, max): a model's
/// corners from `db`, a shape's own size, or a small box for an empty or a
/// camera. `None` for an object that isn't 3D.
pub fn local_bounds(
    scene: &Scene,
    id: ObjectId,
    db: Option<&reign::assets::AssetDb>,
) -> Option<([f32; 3], [f32; 3])> {
    let mesh = scene.get::<MeshRenderer>(id);
    if mesh.is_none() && scene.get::<Transform3D>(id).is_none() {
        return None;
    }
    let model = mesh
        .filter(|m| !m.mesh.is_none())
        .and_then(|m| db?.load(m.mesh).ok())
        .filter(|asset| !asset.positions.is_empty());
    if let Some(asset) = model {
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for p in &asset.positions {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        return Some((lo, hi));
    }
    Some(match mesh.map(|m| m.shape) {
        Some(Shape::Cube | Shape::Sphere) => ([-0.5; 3], [0.5; 3]),
        Some(Shape::Plane) => ([-5.0, 0.0, -5.0], [5.0, 0.0, 5.0]),
        Some(Shape::Grass) => ([-0.3, 0.0, -0.3], [0.3, 0.6, 0.3]),
        None => ([-0.25; 3], [0.25; 3]),
    })
}

/// The eight corners of [`local_bounds`]' box in the world.
pub fn world_box(
    scene: &Scene,
    id: ObjectId,
    db: Option<&reign::assets::AssetDb>,
) -> Option<[[f32; 3]; 8]> {
    let (lo, hi) = local_bounds(scene, id, db)?;
    let world = world_matrix(scene, id);
    Some(std::array::from_fn(|i| {
        let pick = |k: usize| if i >> k & 1 == 0 { lo[k] } else { hi[k] };
        world.transform_point(Vec3::new(pick(0), pick(1), pick(2))).to_array()
    }))
}

/// A sphere round [`world_box`]: for focusing on and picking a model by
/// its real size.
pub fn bounding_sphere_of_box(corners: &[[f32; 3]; 8]) -> ([f32; 3], f32) {
    let mut centre = [0.0f32; 3];
    for c in corners {
        for k in 0..3 {
            centre[k] += c[k] / 8.0;
        }
    }
    let radius = corners
        .iter()
        .map(|c| {
            ((c[0] - centre[0]).powi(2) + (c[1] - centre[1]).powi(2) + (c[2] - centre[2]).powi(2))
                .sqrt()
        })
        .fold(0.0, f32::max);
    (centre, radius.max(0.05))
}

/// Which 3D gizmos the Scene view draws.
#[derive(Clone, Copy, Debug)]
pub struct Gizmos3D {
    /// The ground grid on y = 0, with the x (red) and z (blue) axes.
    pub grid: bool,
    /// What each [`Camera3D`] sees.
    pub cameras: bool,
    /// Each [`Light3D`]'s reach: rings for a point, a cone for a spot.
    pub lights: bool,
    /// Collision shapes, with triggers in blue and solid colliders in green.
    pub colliders: bool,
    /// Only the selected object's cameras, lights and colliders.
    pub selected_only: bool,
}

/// Draws the Scene view's 3D gizmos as seen through `view_projection`, over
/// everything: the grid, cameras' view pyramids, and the selected object's
/// axes (x red, y green, z blue). Leaves the renderer on the world layer
/// with no offset or scale.
pub fn draw_gizmos(
    r: &mut reign::render::Renderer,
    view_projection: &Mat4,
    scene: &Scene,
    selected: Option<ObjectId>,
    show: Gizmos3D,
) {
    use reign::render::Layer;
    r.set_offset(0.0, 0.0);
    r.set_draw_scale(1.0);
    r.set_layer(Layer::Overlay);
    let mut line = |a: Vec3, b: Vec3, color: Color| {
        if let Some((a, b)) = clip_line(view_projection, a, b) {
            r.line(a, b, 1.0, color);
        }
    };
    let shown = |id| !show.selected_only || selected == Some(id);
    if show.grid {
        const HALF: i32 = 10;
        let faint = Color::rgba8(200, 200, 210, 60);
        for i in -HALF..=HALF {
            let (f, h) = (i as f32, HALF as f32);
            let x_line = if i == 0 { Color::rgba8(230, 70, 70, 200) } else { faint };
            let z_line = if i == 0 { Color::rgba8(80, 130, 240, 200) } else { faint };
            line(Vec3::new(-h, 0.0, f), Vec3::new(h, 0.0, f), x_line);
            line(Vec3::new(f, 0.0, -h), Vec3::new(f, 0.0, h), z_line);
        }
    }
    if show.colliders {
        // With the colliders: where agents can walk (each navigation
        // surface's border, in cyan) and each agent's way ahead (yellow).
        let cyan = Color::rgba8(80, 220, 230, 200);
        let path_color = Color::rgba8(250, 220, 90, 230);
        let at = |v: FxVec3| Vec3::new(v.x.to_f32(), v.y.to_f32(), v.z.to_f32());
        let surfaces: Vec<ObjectId> =
            scene.iter::<crate::navmesh::NavMeshSurface>().map(|(id, _)| id).collect();
        for id in surfaces.into_iter().filter(|&id| shown(id)) {
            if let Some(grid) = crate::navmesh::bake(scene, id) {
                for (a, b) in grid.edges() {
                    line(at(a), at(b), cyan);
                }
            }
        }
        // Joints: each anchor (a small cross), the line between them, and
        // a hinge's axis.
        use crate::physics3d::JointGizmo;
        for (id, a, b, kind) in crate::physics3d::joints3d::gizmo_lines(scene) {
            if !shown(id) {
                continue;
            }
            let color = match kind {
                JointGizmo::Anchor => Color::rgba8(255, 150, 60, 230),
                JointGizmo::Link => Color::rgba8(255, 200, 120, 200),
                JointGizmo::Axis => Color::rgba8(255, 90, 200, 230),
            };
            line(Vec3::new(a[0], a[1], a[2]), Vec3::new(b[0], b[1], b[2]), color);
        }
        for (id, agent) in scene.iter::<crate::navmesh::NavAgent3D>().filter(|(id, _)| shown(*id)) {
            let mut from = world_matrix(scene, id).transform_point(Vec3::ZERO);
            for corner in agent.path.iter().skip(agent.corner as usize) {
                let to = at(*corner);
                line(from, to, path_color);
                from = to;
            }
        }
    }
    if show.cameras {
        let yellow = Color::rgba8(250, 220, 90, 220);
        for (id, camera) in scene.iter::<Camera3D>().filter(|(id, _)| shown(*id)) {
            let seen = object_camera(scene, id, camera);
            // The camera's own axes: right, up, and ahead (its -z).
            let ahead = (seen.target - seen.eye).normalize();
            let right = ahead.cross(seen.up).normalize();
            let up = right.cross(ahead);
            let place = |v: Vec3| seen.eye + right * v.x + up * v.y - ahead * v.z;
            // A pyramid one unit deep, as wide as the view.
            let tall = if camera.orthographic {
                camera.size.to_f32() * 0.5
            } else {
                (camera.fov.to_f32().clamp(1.0, 179.0).to_radians() * 0.5).tan()
            };
            let wide = tall * reign::render::VIEW_ASPECT;
            let corners = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].map(|(x, y)| {
                let near = if camera.orthographic {
                    Vec3::new(x * wide, y * tall, 0.0)
                } else {
                    Vec3::ZERO
                };
                (place(near), place(Vec3::new(x * wide, y * tall, -1.0)))
            });
            for i in 0..4 {
                let (from, to) = corners[i];
                line(from, to, yellow);
                line(to, corners[(i + 1) % 4].1, yellow);
            }
        }
    }
    if show.lights {
        // Wind: each zone's way as arrows (a Directional zone's in a small
        // fan of three, a Spherical one's pointing out round its reach),
        // longer the stronger it blows; each swaying plant's pivot and the
        // height it bends over.
        let teal = Color::rgba8(120, 230, 200, 220);
        let arrow = |from: Vec3, way: Vec3, length: f32| {
            let to = from + way * length;
            let side =
                if way.y.abs() < 0.9 { way.cross(Vec3::Y) } else { way.cross(Vec3::X) }.normalize();
            let head = length.min(1.0) * 0.3;
            [
                (from, to),
                (to, to - way * head + side * head * 0.6),
                (to, to - way * head - side * head * 0.6),
            ]
        };
        let wind_sources = crate::wind::sources(scene);
        for ((id, zone), source) in scene.iter::<crate::wind::WindZone>().zip(&wind_sources) {
            if !shown(id) {
                continue;
            }
            let length = 1.0 + source.main.abs().min(10.0) * 0.5;
            if source.spherical {
                let r = source.radius.max(0.1);
                for way in [Vec3::X, -Vec3::X, Vec3::Z, -Vec3::Z, Vec3::Y] {
                    for (a, b) in
                        arrow(source.position + way * (r * 0.15), way, (r * 0.35).min(length))
                    {
                        line(a, b, teal);
                    }
                    line(source.position + way * (r * 0.95), source.position + way * r, teal);
                }
            } else {
                let d = source.direction;
                let side =
                    if d.y.abs() < 0.9 { d.cross(Vec3::Y) } else { d.cross(Vec3::X) }.normalize();
                for offset in [-0.6, 0.0, 0.6] {
                    for (a, b) in
                        arrow(source.position + side * offset - d * (length * 0.5), d, length)
                    {
                        line(a, b, teal);
                    }
                }
            }
            // Gusts and turbulence as a faint cross-wind tick.
            if zone.turbulence > reign::core::Fx::ZERO {
                let faint = Color::rgba8(120, 230, 200, 110);
                let p = source.position + Vec3::Y * 0.3;
                line(p - Vec3::X * 0.3, p + Vec3::X * 0.3, faint);
                line(p - Vec3::Z * 0.3, p + Vec3::Z * 0.3, faint);
            }
        }
        let green = Color::rgba8(150, 230, 110, 200);
        for (id, sway) in scene.iter::<crate::wind::WindSway>().filter(|(id, _)| shown(*id)) {
            let m = world_matrix(scene, id);
            let pivot = m.transform_point(Vec3::ZERO);
            let up = m.transform_vector(Vec3::Y);
            let up = if up.length() > 1e-6 { up.normalize() } else { Vec3::Y };
            let set = sway.height.to_f32();
            let tall = if set > 0.0 { set * m.transform_vector(Vec3::Y).length() } else { 1.0 };
            for axis in [Vec3::X, Vec3::Z] {
                line(pivot - axis * 0.2, pivot + axis * 0.2, green);
            }
            line(pivot, pivot + up * tall, green);
        }
        // Each reflection probe's box, in pale blue.
        let blue = Color::rgba8(150, 210, 255, 160);
        for (id, probe) in scene.iter::<ReflectionProbe3D>().filter(|(id, _)| shown(*id)) {
            let p = render_probe(scene, id, probe);
            let (c, h) = (p.position, p.half_extents);
            let corner = |i: u32| {
                let s = |bit: u32| if i & bit == 0 { -1.0 } else { 1.0 };
                c + Vec3::new(h.x * s(1), h.y * s(2), h.z * s(4))
            };
            for i in 0..8u32 {
                for bit in [1, 2, 4] {
                    if i & bit == 0 {
                        line(corner(i), corner(i | bit), blue);
                    }
                }
            }
            for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
                line(c - axis * 0.2, c + axis * 0.2, blue);
            }
        }
        for (id, light) in scene.iter::<Light3D>().filter(|(id, _)| shown(*id)) {
            let l = render_light(scene, id, light);
            let alpha = if light.on { 200 } else { 70 };
            let c = light.color;
            let color = Color::rgba8(c.r, c.g, c.b, alpha);
            // A small star at the light itself.
            for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
                line(l.position - axis * 0.15, l.position + axis * 0.15, color);
            }
            const STEPS: usize = 32;
            let ring = |centre: Vec3, u: Vec3, v: Vec3, radius: f32| {
                (0..=STEPS).map(move |i| {
                    let a = std::f32::consts::TAU * i as f32 / STEPS as f32;
                    centre + (u * a.cos() + v * a.sin()) * radius
                })
            };
            let mut polyline = |points: Vec<Vec3>, color: Color| {
                for pair in points.windows(2) {
                    line(pair[0], pair[1], color);
                }
            };
            let faint = Color::rgba8(c.r, c.g, c.b, alpha / 2);
            match l.spot {
                None => {
                    for (u, v) in [(Vec3::X, Vec3::Y), (Vec3::Y, Vec3::Z), (Vec3::Z, Vec3::X)] {
                        polyline(ring(l.position, u, v, l.range).collect(), faint);
                    }
                }
                Some(spot) => {
                    let d = spot.direction;
                    let u = if d.y.abs() < 0.9 { d.cross(Vec3::Y) } else { d.cross(Vec3::X) }
                        .normalize();
                    let v = d.cross(u);
                    let end = l.position + d * (l.range * spot.outer_angle.cos());
                    let radius = l.range * spot.outer_angle.sin();
                    let rim: Vec<Vec3> = ring(end, u, v, radius).collect();
                    for p in rim.iter().step_by(STEPS / 4) {
                        polyline(vec![l.position, *p], faint);
                    }
                    polyline(rim, faint);
                }
            }
        }
    }
    if show.colliders {
        for (id, shape, trigger) in crate::physics3d::colliders(scene) {
            if !shown(id) {
                continue;
            }
            let alpha = if selected == Some(id) { 255 } else { 160 };
            let color = if trigger {
                Color::rgba8(110, 200, 230, alpha)
            } else {
                Color::rgba8(120, 230, 140, alpha)
            };
            collider_wireframe(shape, &mut |a, b| line(a, b, color));
        }
    }
    if let Some(id) = selected
        && let Some((_, radius)) = bounding_sphere(scene, id)
    {
        let world = world_matrix(scene, id);
        let centre = world.transform_point(Vec3::ZERO);
        let length = radius.max(0.5) * 1.2;
        for (axis, color) in [
            (Vec3::X, Color::rgb8(240, 70, 70)),
            (Vec3::Y, Color::rgb8(90, 220, 90)),
            (Vec3::Z, Color::rgb8(80, 140, 250)),
        ] {
            let way = world.transform_vector(axis).normalize();
            line(centre, centre + way * length, color);
        }
    }
    r.set_layer(Layer::World);
}

/// Outlines the exact world-space shape used by physics, including its
/// offset, scale and rotation. Float conversion stays on this drawing side.
fn collider_wireframe(shape: reign::physics::shape3d::Shape3D, line: &mut impl FnMut(Vec3, Vec3)) {
    use reign::physics::precise::{ONE, P3};
    use reign::physics::shape3d::Shape3D;

    let point = |p: P3| {
        let [x, y, z] = p.to_f32();
        Vec3::new(x, y, z)
    };
    // A full circle has 32 segments; a hemispherical end has 16.
    let arc = |centre: Vec3,
               u: Vec3,
               v: Vec3,
               radius: f32,
               steps: usize,
               line: &mut dyn FnMut(Vec3, Vec3)| {
        let at = |i: usize| {
            let angle = std::f32::consts::TAU * i as f32 / 32.0;
            centre + (u * angle.cos() + v * angle.sin()) * radius
        };
        for i in 0..steps {
            line(at(i), at(i + 1));
        }
    };
    match shape {
        Shape3D::Box { centre, axes, half } => {
            let corner = |i: usize| {
                let sign = |bit| if i & bit == 0 { -1 } else { 1 };
                point(
                    centre
                        + axes.apply(P3::new(half.x * sign(1), half.y * sign(2), half.z * sign(4))),
                )
            };
            for i in 0..8 {
                for bit in [1, 2, 4] {
                    if i & bit == 0 {
                        line(corner(i), corner(i | bit));
                    }
                }
            }
        }
        Shape3D::Round { a, b, radius } => {
            let (a, b, radius) = (point(a), point(b), radius as f32 / ONE as f32);
            let delta = b - a;
            if delta.length() < f32::EPSILON {
                for (u, v) in [(Vec3::X, Vec3::Y), (Vec3::Y, Vec3::Z), (Vec3::Z, Vec3::X)] {
                    arc(a, u, v, radius, 32, line);
                }
            } else {
                let axis = delta.normalize();
                let u = if axis.y.abs() < 0.9 { axis.cross(Vec3::Y) } else { axis.cross(Vec3::X) }
                    .normalize();
                let v = axis.cross(u);
                for centre in [a, b] {
                    arc(centre, u, v, radius, 32, line);
                }
                for side in [u, v] {
                    arc(a, side, -axis, radius, 16, line);
                    arc(b, side, axis, radius, 16, line);
                    for direction in [side, -side] {
                        line(a + direction * radius, b + direction * radius);
                    }
                }
            }
        }
    }
}

/// The part of the line from `a` to `b` in front of the camera, in view
/// pixels, or `None` if it's all behind.
fn clip_line(view_projection: &Mat4, a: Vec3, b: Vec3) -> Option<((f32, f32), (f32, f32))> {
    const NEAR_W: f32 = 1e-3;
    let clip = |p: Vec3| *view_projection * [p.x, p.y, p.z, 1.0];
    let (mut ca, mut cb) = (clip(a), clip(b));
    if ca[3] < NEAR_W && cb[3] < NEAR_W {
        return None;
    }
    // Cut the end behind the camera back to where it crosses.
    let cut = |behind: [f32; 4], front: [f32; 4]| {
        let t = (NEAR_W - behind[3]) / (front[3] - behind[3]);
        std::array::from_fn(|i| behind[i] + (front[i] - behind[i]) * t)
    };
    if ca[3] < NEAR_W {
        ca = cut(ca, cb);
    } else if cb[3] < NEAR_W {
        cb = cut(cb, ca);
    }
    let to_px = |c: [f32; 4]| {
        let (x, y) = (c[0] / c[3], c[1] / c[3]);
        let px = (
            (x + 1.0) * 0.5 * reign::render::VIEW_WIDTH as f32,
            (1.0 - y) * 0.5 * reign::render::VIEW_HEIGHT as f32,
        );
        // Far off-screen ends (nearly at the camera's plane) stay finite.
        let limit = 100_000.0;
        (px.0.clamp(-limit, limit), px.1.clamp(-limit, limit))
    };
    Some((to_px(ca), to_px(cb)))
}

/// The camera's post-processing, like a Unity Volume with its overrides:
/// depth of field, tonemapping, white balance, chromatic aberration and
/// lens distortion, bloom, colour grading, the vignette and film grain,
/// over the whole frame, 2D and 3D alike. It needs no camera: put it on
/// any object. The first active one counts. Scripts can change its fields
/// every tick for effects (a flash of aberration when a gun fires).
///
/// Depth of field needs depths: meshes have their own; 2D sprites get one
/// from their `z` with `layer_blur` (the focus layer at the focus
/// distance, each layer behind `layer_spacing` further, each in front
/// nearer), so parallax layers blur and the gameplay layer stays sharp.
/// Everything else counts as far away.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct PostProcess {
    /// What's out of focus blurs: by distance ranges (Gaussian) or like a
    /// real lens (Bokeh).
    pub depth_of_field: DepthOfFieldKind,
    /// Name of an active object to keep in focus, by its [`Transform3D`]
    /// seen from the main [`Camera3D`]. Empty uses `focus_distance`.
    pub focus_on: String,
    /// Where it's sharp, in units from the camera. Bokeh focuses here;
    /// Gaussian's distances below are for this focus, and move with it
    /// when `focus_on` sets it.
    #[reflect(range(0, 10000))]
    pub focus_distance: Fx,
    /// Gaussian: sharp up to here, blurring more until `blur_end`.
    #[reflect(range(0, 10000))]
    pub blur_start: Fx,
    #[reflect(range(0, 10000))]
    pub blur_end: Fx,
    /// Gaussian: also blurs what's nearer than `near_blur_end`, most at
    /// `near_blur_start`.
    pub near_blur: bool,
    #[reflect(range(0, 10000))]
    pub near_blur_start: Fx,
    #[reflect(range(0, 10000))]
    pub near_blur_end: Fx,
    /// Bokeh: the f-stop. Smaller blurs more.
    #[reflect(range(1, 32))]
    pub aperture: Fx,
    /// Bokeh: the lens's focal length in mm. Longer blurs more.
    #[reflect(range(1, 300))]
    pub focal_length: Fx,
    /// The widest blur, a radius in world pixels.
    #[reflect(range(0, 32))]
    pub max_blur: Fx,
    pub quality: BlurQuality,
    /// 2D: sprites, tiles and images blur by their `z` (see above).
    pub layer_blur: bool,
    /// 2D: the `z` that's in focus.
    pub focus_layer: i32,
    /// 2D: how far apart each `z` is, in units.
    #[reflect(range(0, 1000))]
    pub layer_spacing: Fx,
    pub tonemapping: TonemappingKind,
    /// White balance: -100 cooler (bluer) to 100 warmer (yellower).
    #[reflect(range(-100, 100))]
    pub temperature: Fx,
    /// White balance: -100 greener to 100 more magenta.
    #[reflect(range(-100, 100))]
    pub tint: Fx,
    /// Colour fringes towards the edges of the screen, 0 to 1.
    #[reflect(range(0, 1))]
    pub chromatic_aberration: Fx,
    /// -1 (pincushion) to 1 (barrel); 0 is off.
    #[reflect(range(-1, 1))]
    pub lens_distortion: Fx,
    /// Zooms the distorted picture: above 1 hides the edges barrel
    /// distortion pulls in.
    #[reflect(range(0, 5))]
    pub distortion_scale: Fx,
    /// Colours the bloom.
    pub bloom_tint: Rgba8,
    /// How much bright light glows past its edges: 0 is off.
    #[reflect(range(0, 4))]
    pub bloom: Fx,
    /// Brightness where bloom starts, in linear light.
    #[reflect(range(0, 4))]
    pub bloom_threshold: Fx,
    /// Multiplies the light before tonemapping: above 1 brighter.
    #[reflect(range(0, 8))]
    pub exposure: Fx,
    /// 0 grey, 1 as drawn, above 1 more vivid.
    #[reflect(range(0, 3))]
    pub saturation: Fx,
    /// Around mid grey: 1 as drawn.
    #[reflect(range(0, 3))]
    pub contrast: Fx,
    /// Darkens the corners: 0 none.
    #[reflect(range(0, 2))]
    pub vignette: Fx,
    /// Film grain: 0 none.
    #[reflect(range(0, 1))]
    pub grain: Fx,
}

/// How a [`PostProcess`] blurs what's out of focus.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Reflect)]
pub enum DepthOfFieldKind {
    #[default]
    Off,
    /// By distance: `blur_start`, `blur_end`, and the near blur.
    Gaussian,
    /// Like a camera lens: `focus_distance`, `aperture`, `focal_length`.
    Bokeh,
}

/// How many taps depth of field's blur takes a pixel: more is smoother
/// and costs more.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Reflect)]
pub enum BlurQuality {
    Low,
    #[default]
    Medium,
    High,
}

/// How a [`PostProcess`] brings bright light into the screen's range.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Reflect)]
pub enum TonemappingKind {
    /// Colours as drawn, highlights rolled off softly.
    #[default]
    Soft,
    /// Clips at white.
    None,
    /// A gentle filmic curve that keeps hues.
    Neutral,
    /// Film-like contrast; bright colours wash towards white.
    Aces,
}

impl Default for PostProcess {
    fn default() -> Self {
        PostProcess {
            depth_of_field: DepthOfFieldKind::Off,
            focus_on: String::new(),
            focus_distance: Fx::from_px(10),
            blur_start: Fx::from_px(10),
            blur_end: Fx::from_px(30),
            near_blur: false,
            near_blur_start: Fx::from_px(2),
            near_blur_end: Fx::from_px(8),
            aperture: Fx::from_subpx(5, 154),
            focal_length: Fx::from_px(50),
            max_blur: Fx::from_px(6),
            quality: BlurQuality::Medium,
            layer_blur: false,
            focus_layer: 0,
            layer_spacing: Fx::from_px(5),
            tonemapping: TonemappingKind::Soft,
            temperature: Fx::ZERO,
            tint: Fx::ZERO,
            chromatic_aberration: Fx::ZERO,
            lens_distortion: Fx::ZERO,
            distortion_scale: Fx::ONE,
            bloom_tint: Rgba8::rgb(255, 255, 255),
            bloom: Fx::ZERO,
            bloom_threshold: Fx::ONE,
            exposure: Fx::ONE,
            saturation: Fx::ONE,
            contrast: Fx::ONE,
            vignette: Fx::from_subpx(0, 141),
            grain: Fx::ZERO,
        }
    }
}

impl PostProcess {
    /// Puts its bloom, grading, vignette and grain into the frame's lighting.
    pub fn grade(&self, lighting: &mut reign::render::Lighting) {
        lighting.bloom = self.bloom.to_f32().max(0.0);
        lighting.bloom_threshold = self.bloom_threshold.to_f32().max(0.0);
        lighting.exposure = self.exposure.to_f32().max(0.0);
        lighting.saturation = self.saturation.to_f32().max(0.0);
        lighting.contrast = self.contrast.to_f32().max(0.0);
        lighting.vignette = self.vignette.to_f32().max(0.0);
        lighting.grain = self.grain.to_f32().max(0.0);
    }
}

/// Where 2D layers sit for depth of field: see [`layer_depths`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayerDepths {
    /// The focus layer's distance.
    pub focus: f32,
    pub focus_layer: i32,
    pub spacing: f32,
}

impl LayerDepths {
    /// The distance depth of field takes 2D at `z` to be at.
    pub fn depth(&self, z: i32) -> f32 {
        let layers = (i64::from(self.focus_layer) - i64::from(z)) as f32;
        (self.focus + layers * self.spacing).max(0.0)
    }
}

/// Where the scene's first [`PostProcess`] focuses: the distance along the
/// main camera's view to `focus_on`'s object, or `focus_distance`.
fn focus(scene: &Scene, p: &PostProcess) -> f32 {
    let named = (!p.focus_on.is_empty())
        .then(|| {
            scene.ids().find(|&o| scene.is_active(o) && scene.name(o) == Some(p.focus_on.as_str()))
        })
        .flatten();
    let Some(id) = named else { return p.focus_distance.to_f32().max(0.0) };
    let camera = scene_camera(scene);
    let at = world_matrix(scene, id).transform_point(Vec3::ZERO);
    let ahead = (camera.target - camera.eye).normalize();
    (at - camera.eye).dot(ahead).max(0.0)
}

/// The renderer's camera effects from the scene's first [`PostProcess`];
/// `None` if it has none.
pub fn camera_effects(scene: &Scene) -> Option<reign::render::CameraEffects> {
    use reign::render::{
        CameraEffects, DepthOfField, DofMode, DofQuality, LensDistortion, Tonemapping, WhiteBalance,
    };
    let (_, p) = scene.iter::<PostProcess>().next()?;
    let focus = focus(scene, p);
    let shift = focus - p.focus_distance.to_f32();
    let moved = |d: Fx| (d.to_f32() + shift).max(0.0);
    let mode = match p.depth_of_field {
        DepthOfFieldKind::Off => None,
        DepthOfFieldKind::Gaussian => Some(DofMode::Gaussian {
            start: moved(p.blur_start),
            end: moved(p.blur_end),
            near: p.near_blur.then(|| (moved(p.near_blur_start), moved(p.near_blur_end))),
        }),
        DepthOfFieldKind::Bokeh => Some(DofMode::Bokeh {
            focus_distance: focus,
            aperture: p.aperture.to_f32(),
            focal_length: p.focal_length.to_f32(),
        }),
    };
    Some(CameraEffects {
        depth_of_field: mode.map(|mode| DepthOfField {
            mode,
            max_radius: p.max_blur.to_f32().max(0.0),
            quality: match p.quality {
                BlurQuality::Low => DofQuality::Low,
                BlurQuality::Medium => DofQuality::Medium,
                BlurQuality::High => DofQuality::High,
            },
            ..DepthOfField::default()
        }),
        tonemapping: match p.tonemapping {
            TonemappingKind::Soft => Tonemapping::Soft,
            TonemappingKind::None => Tonemapping::None,
            TonemappingKind::Neutral => Tonemapping::Neutral,
            TonemappingKind::Aces => Tonemapping::Aces,
        },
        chromatic_aberration: p.chromatic_aberration.to_f32(),
        white_balance: WhiteBalance { temperature: p.temperature.to_f32(), tint: p.tint.to_f32() },
        lens_distortion: LensDistortion {
            intensity: p.lens_distortion.to_f32(),
            scale: p.distortion_scale.to_f32(),
        },
        bloom_tint: color(p.bloom_tint),
        ..CameraEffects::default()
    })
}

/// Where 2D layers sit for depth of field, from the scene's first
/// [`PostProcess`]: `None` unless its depth of field is on with
/// `layer_blur`. Give each sprite its layer's depth with
/// `Renderer::set_sprite_depth`.
pub fn layer_depths(scene: &Scene) -> Option<LayerDepths> {
    let (_, p) = scene.iter::<PostProcess>().next()?;
    if p.depth_of_field == DepthOfFieldKind::Off || !p.layer_blur {
        return None;
    }
    Some(LayerDepths {
        focus: focus(scene, p),
        focus_layer: p.focus_layer,
        spacing: p.layer_spacing.to_f32(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Vec3, b: Vec3) -> bool {
        (a - b).length() < 1e-3
    }

    #[test]
    fn post_processing_is_off_until_a_post_process_turns_it_on() {
        let mut scene = Scene::new();
        assert_eq!(camera_effects(&scene), None);
        assert_eq!(layer_depths(&scene), None);
        let id = scene.spawn("Volume");
        scene.insert(id, PostProcess::default());
        let effects = camera_effects(&scene).unwrap();
        assert_eq!(effects, reign::render::CameraEffects::default(), "the defaults change nothing");
        // A scene saved before any of the fields loads with the defaults.
        let old: PostProcess = ron::from_str("()").unwrap();
        assert_eq!(old, PostProcess::default());
    }

    #[test]
    fn post_process_settings_reach_the_renderer() {
        use reign::render::{DofMode, Tonemapping};
        let mut scene = Scene::new();
        let id = scene.spawn("Volume");
        scene.insert(
            id,
            PostProcess {
                depth_of_field: DepthOfFieldKind::Bokeh,
                aperture: Fx::from_px(2),
                focal_length: Fx::from_px(85),
                focus_distance: Fx::from_px(4),
                tonemapping: TonemappingKind::Aces,
                temperature: Fx::from_px(20),
                chromatic_aberration: Fx::from_subpx(0, 128),
                ..Default::default()
            },
        );
        let e = camera_effects(&scene).unwrap();
        let dof = e.depth_of_field.unwrap();
        assert_eq!(
            dof.mode,
            DofMode::Bokeh { focus_distance: 4.0, aperture: 2.0, focal_length: 85.0 }
        );
        assert_eq!(dof.max_radius, 6.0);
        assert_eq!(e.tonemapping, Tonemapping::Aces);
        assert_eq!((e.white_balance.temperature, e.chromatic_aberration), (20.0, 0.5));
    }

    #[test]
    fn focus_follows_the_named_object_from_the_camera() {
        use reign::render::DofMode;
        let mut scene = Scene::new();
        let camera = scene.spawn("Camera");
        scene.insert(camera, Transform3D::at(FxVec3::from_units(0, 0, 10)));
        scene.insert(camera, Camera3D::default());
        let hero = scene.spawn("Hero");
        scene.insert(hero, Transform3D::at(FxVec3::from_units(3, 0, 4)));
        let volume = scene.spawn("Volume");
        let gaussian = PostProcess {
            depth_of_field: DepthOfFieldKind::Gaussian,
            focus_on: "Hero".into(),
            focus_distance: Fx::from_px(10),
            blur_start: Fx::from_px(12),
            blur_end: Fx::from_px(20),
            ..Default::default()
        };
        scene.insert(volume, gaussian.clone());
        // The camera looks down -z from z 10: the hero is 6 ahead (its side
        // offset doesn't count), so the ranges move 4 nearer.
        let mode = camera_effects(&scene).unwrap().depth_of_field.unwrap().mode;
        assert_eq!(mode, DofMode::Gaussian { start: 8.0, end: 16.0, near: None });
        scene.insert(volume, PostProcess { depth_of_field: DepthOfFieldKind::Bokeh, ..gaussian });
        let mode = camera_effects(&scene).unwrap().depth_of_field.unwrap().mode;
        assert!(matches!(mode, DofMode::Bokeh { focus_distance, .. } if focus_distance == 6.0));
        // A name nobody has falls back to the focus distance.
        let mut p = scene.get::<PostProcess>(volume).unwrap().clone();
        p.focus_on = "Nobody".into();
        scene.insert(volume, p);
        let mode = camera_effects(&scene).unwrap().depth_of_field.unwrap().mode;
        assert!(matches!(mode, DofMode::Bokeh { focus_distance, .. } if focus_distance == 10.0));
    }

    #[test]
    fn layers_get_depths_around_the_focus_layer() {
        let mut scene = Scene::new();
        let volume = scene.spawn("Volume");
        let p = PostProcess {
            depth_of_field: DepthOfFieldKind::Gaussian,
            layer_blur: true,
            focus_layer: 2,
            ..Default::default()
        };
        scene.insert(volume, PostProcess { layer_blur: false, ..p.clone() });
        assert_eq!(layer_depths(&scene), None, "only with layer blur");
        scene.insert(volume, p);
        let layers = layer_depths(&scene).unwrap();
        assert_eq!(layers.depth(2), 10.0, "the focus layer at the focus");
        assert_eq!(layers.depth(0), 20.0, "two layers behind: further");
        assert_eq!(layers.depth(3), 5.0, "in front: nearer");
        assert_eq!(layers.depth(50), 0.0, "never behind the camera");
        // With the defaults the background blurs and the focus layer doesn't.
        let dof = camera_effects(&scene).unwrap().depth_of_field.unwrap();
        assert_eq!(dof.circle_of_confusion(layers.depth(2)), 0.0);
        assert!(dof.circle_of_confusion(layers.depth(-2)) > 2.0);
    }

    #[test]
    fn ambient_occlusion_is_off_until_asked_for_and_passes_its_settings_on() {
        let mut scene = Scene::new();
        let id = scene.spawn("Environment");
        scene.insert(id, Environment3D::default());
        let env = scene_environment(&scene).unwrap();
        assert_eq!(env.ambient_occlusion, None, "old scenes look the same");
        scene.insert(
            id,
            Environment3D {
                ambient_occlusion: true,
                ao_intensity: Fx::from_subpx(2, 0),
                ao_radius: Fx::from_subpx(1, 128),
                ..Default::default()
            },
        );
        let ao = scene_environment(&scene).unwrap().ambient_occlusion.unwrap();
        assert_eq!((ao.intensity, ao.radius), (2.0, 1.5));
        // A scene saved before these fields loads with them at their defaults.
        let old: Environment3D = ron::from_str("(draw_sky: false)").unwrap();
        assert!(!old.ambient_occlusion);
        assert_eq!((old.ao_intensity, old.ao_radius), (Fx::ONE, Fx::from_subpx(0, 128)));
    }

    #[test]
    fn collider_box_wireframe_follows_its_turned_collision_boundary() {
        use reign::physics::precise::{Basis, ONE, P3};
        use reign::physics::shape3d::Shape3D;
        let shape = Shape3D::Box {
            centre: P3::units(7, -3, 2),
            axes: Basis::from_degrees(FxVec3::from_units(23, 48, -31)),
            half: P3::units(1, 2, 3),
        };
        let mut edges = Vec::new();
        collider_wireframe(shape, &mut |a, b| edges.push((a, b)));
        assert_eq!(edges.len(), 12);
        for (a, b) in edges {
            let length = (b - a).length();
            assert!([2.0, 4.0, 6.0].iter().any(|n| (length - n).abs() < 0.002));
            for p in [a, b, (a + b) * 0.5] {
                let [x, y, z] = p.to_array().map(|v| (v * ONE as f32).round() as i64);
                let (depth, _) = shape.depth_at(P3::new(x, y, z));
                assert!(depth.abs() < ONE / 256, "wireframe left collision boundary: {depth}");
            }
        }
    }

    #[test]
    fn round_wireframes_cover_sphere_and_capsule_surfaces() {
        use reign::physics::precise::{ONE, P3};
        use reign::physics::shape3d::Shape3D;
        let a = P3::units(-2, 3, 1);
        for b in [a, a + P3::units(3, 4, 0), a + P3::units(0, 4, 0)] {
            let shape = Shape3D::Round { a, b, radius: ONE };
            let mut edges = Vec::new();
            collider_wireframe(shape, &mut |a, b| edges.push((a, b)));
            assert_eq!(edges.len(), if a == b { 96 } else { 132 });
            let convert = |p: P3| {
                let [x, y, z] = p.to_f32();
                Vec3::new(x, y, z)
            };
            let (start, end) = (convert(a), convert(b));
            let axis = (end - start).normalize();
            let length = (end - start).length();
            for p in edges.iter().flat_map(|&(a, b)| [a, b]) {
                let along = (p - start).dot(axis).clamp(0.0, length);
                let distance = (p - (start + axis * along)).length();
                assert!((distance - 1.0).abs() < 1e-4, "{p:?}: {distance}");
            }
            if a != b {
                for tip in [start - axis, end + axis] {
                    assert!(edges.iter().any(|&(a, b)| close(a, tip) || close(b, tip)));
                }
            }
        }
    }

    #[test]
    fn children_are_placed_inside_their_parents() {
        let mut scene = Scene::new();
        let parent = scene.spawn("Parent");
        scene.insert(
            parent,
            Transform3D {
                position: FxVec3::from_units(10, 0, 0),
                rotation: FxVec3::from_units(0, 90, 0),
                scale: FxVec3::from_units(2, 2, 2),
            },
        );
        // A plain object between them passes its parent's transform on.
        let middle = scene.spawn_child(parent, "Middle");
        let child = scene.spawn_child(middle, "Child");
        scene.insert(child, Transform3D::at(FxVec3::from_units(0, 0, 1)));
        let at = world_matrix(&scene, child).transform_point(Vec3::ZERO);
        // One unit along z, turned to +x by the parent's yaw, doubled.
        assert!(close(at, Vec3::new(12.0, 0.0, 0.0)), "{at:?}");
    }

    #[test]
    fn the_highest_priority_camera_wins_and_can_look_at_an_object() {
        let mut scene = Scene::new();
        assert_eq!(scene_camera(&scene), RenderCamera::default());
        let low = scene.spawn("Low");
        scene.insert(low, Camera3D { priority: -1, ..Default::default() });
        let high = scene.spawn("High");
        scene.insert(high, Transform3D::at(FxVec3::from_units(0, 5, 10)));
        scene.insert(high, Camera3D { look_at: "Target".into(), ..Default::default() });
        let target = scene.spawn("Target");
        scene.insert(target, Transform3D::at(FxVec3::from_units(3, 0, 0)));
        let camera = scene_camera(&scene);
        assert!(close(camera.eye, Vec3::new(0.0, 5.0, 10.0)));
        assert!(close(camera.target, Vec3::new(3.0, 0.0, 0.0)));
    }

    #[test]
    fn an_unaimed_camera_looks_down_its_negative_z() {
        let mut scene = Scene::new();
        let id = scene.spawn("Camera");
        scene.insert(
            id,
            Transform3D { rotation: FxVec3::from_units(0, 90, 0), ..Default::default() },
        );
        scene.insert(id, Camera3D::default());
        let camera = scene_camera(&scene);
        // Turned a quarter left, -z points along -x.
        assert!(close((camera.target - camera.eye).normalize(), Vec3::new(-1.0, 0.0, 0.0)));
    }

    #[test]
    fn the_newer_3d_menu_items_make_ready_objects() {
        let mut scene = Scene::new();
        for item in &CREATE_ITEMS[9..] {
            let id = create(&mut scene, item, None).expect(item);
            assert_eq!(scene.name(id), item.rsplit('/').next(), "named by the last part");
        }
        assert_eq!(scene.iter::<crate::terrain::Terrain3D>().count(), 1);
        assert!(scene.iter::<crate::foliage::Foliage>().all(|(_, f)| f.snap_to_ground));
        assert_eq!(scene.iter::<crate::daynight::DayNightCycle>().count(), 1);
        assert_eq!(scene.iter::<crate::physics3d::Rigidbody3D>().count(), 4);
        assert_eq!(scene.iter::<crate::physics3d::Joint3D>().count(), 1);
        assert_eq!(scene.iter::<crate::ocean::Ocean3D>().count(), 1);
        assert_eq!(scene.iter::<crate::ocean::Buoyancy3D>().count(), 1);
        assert_eq!(scene.iter::<crate::wind::WindZone>().count(), 1);
        assert_eq!(scene.iter::<crate::fog3d::FogVolume3D>().count(), 1);
        assert_eq!(scene.iter::<crate::decal::Decal3D>().count(), 1);
        assert_eq!(scene.iter::<PostProcess>().count(), 1);
        assert!(create(&mut scene, "3D Object/Effects/Nothing", None).is_none());
        // A ball dropped on the floor comes to rest on it.
        let mut floor_scene = Scene::new();
        create(&mut floor_scene, "3D Object/Physics/Floor", None);
        let ball = create(&mut floor_scene, "3D Object/Physics/Ball", None).unwrap();
        for _ in 0..600 {
            crate::physics3d::step(&mut floor_scene);
        }
        let y = floor_scene.get::<Transform3D>(ball).unwrap().position.y;
        assert!((y.to_f32() - 0.5).abs() < 0.05, "resting on the floor: {y}");
    }

    #[test]
    fn every_3d_menu_item_makes_an_object() {
        let mut scene = Scene::new();
        for item in &CREATE_ITEMS[..9] {
            let id = create(&mut scene, item, None).expect(item);
            assert_eq!(scene.name(id), item.strip_prefix("3D Object/"));
        }
        assert_eq!(scene.iter::<MeshRenderer>().count(), 3);
        assert_eq!(scene.iter::<Camera3D>().count(), 1);
        assert_eq!(scene.iter::<DirectionalLight>().count(), 1);
        assert_eq!(scene.iter::<Light3D>().count(), 2);
        assert_eq!(scene.iter::<Environment3D>().count(), 1);
        assert_eq!(
            scene_environment(&scene),
            Some(reign::render::Environment { sun_size: 1.5, ..Default::default() })
        );
        assert!(create(&mut scene, "2D Object/Text", None).is_none());
        // The spot points straight down.
        let (spot, light) =
            scene.iter::<Light3D>().find(|(_, l)| l.kind == LightKind::Spot).unwrap();
        let dir = render_light(&scene, spot, light).spot.unwrap().direction;
        assert!((dir - -Vec3::Y).length() < 1e-4, "{dir:?}");
        assert!(!render_light(&scene, spot, light).shadows, "off by default, as in URP");
        let shadowed = Light3D { shadows: true, ..light.clone() };
        assert!(render_light(&scene, spot, &shadowed).shadows);
        // The new camera sees what the default view saw: the origin, ahead.
        let camera = scene_camera(&scene);
        let ahead = (camera.target - camera.eye).normalize();
        let to_origin = (Vec3::ZERO - camera.eye).normalize();
        assert!(ahead.dot(to_origin) > 0.999, "{ahead:?} vs {to_origin:?}");
    }

    #[test]
    fn handles_move_and_turn_in_the_parents_space() {
        let mut scene = Scene::new();
        let parent = scene.spawn("Parent");
        // Turned a quarter left and doubled.
        scene.insert(
            parent,
            Transform3D {
                rotation: FxVec3::from_units(0, 90, 0),
                scale: FxVec3::from_units(2, 2, 2),
                ..Default::default()
            },
        );
        let child = scene.spawn_child(parent, "Child");
        let start = Transform3D::default();
        scene.insert(child, start.clone());
        // Two units along world +x is one unit along the parent's +z.
        let moved = moved(&scene, child, &start, [2.0, 0.0, 0.0]);
        assert_eq!(moved.position, FxVec3::from_units(0, 0, 1));
        scene.insert(child, moved.clone());
        let at = world_matrix(&scene, child).transform_point(Vec3::ZERO);
        assert!(close(at, Vec3::new(2.0, 0.0, 0.0)), "{at:?}");

        // A quarter turn about world y on top of the parent's.
        let turned = turned(&scene, child, &moved, [0.0, 1.0, 0.0], std::f32::consts::FRAC_PI_2);
        assert_eq!(turned.rotation, FxVec3::from_units(0, 90, 0));
        // About world x, with the parent turned: it shows up on local z.
        let tipped = turned_about_x(&scene, child, &moved);
        scene.insert(child, tipped);
        let up = world_matrix(&scene, child).transform_vector(Vec3::Y).normalize();
        assert!(close(up, Vec3::new(0.0, 0.0, 1.0)), "{up:?}");
    }

    fn turned_about_x(scene: &Scene, id: ObjectId, start: &Transform3D) -> Transform3D {
        turned(scene, id, start, [1.0, 0.0, 0.0], std::f32::consts::FRAC_PI_2)
    }

    #[test]
    fn reflection_probes_take_their_box_round_the_object() {
        let mut scene = Scene::new();
        let parent = scene.spawn("Room");
        scene.insert(parent, Transform3D::at(FxVec3::from_units(10, 0, 0)));
        let id = scene.spawn_child(parent, "Probe");
        scene.insert(id, Transform3D::at(FxVec3::from_units(0, 2, 0)));
        let probe = ReflectionProbe3D {
            size: FxVec3::from_units(6, 4, -8),
            box_projection: true,
            ..Default::default()
        };
        scene.insert(id, probe.clone());
        let p = render_probe(&scene, id, &probe);
        assert!(close(p.position, Vec3::new(10.0, 2.0, 0.0)));
        assert!(close(p.half_extents, Vec3::new(3.0, 2.0, 4.0)), "half of each size, positive");
        assert!(p.box_projection && !p.realtime);
        assert_eq!(scene.iter::<ReflectionProbe3D>().count(), 1);
    }

    /// A two-joint arm: the second joint one unit up the first, turning a
    /// quarter about z over one second.
    fn arm() -> Mesh {
        use reign::assets::skeleton::{Channel, Interpolation, Property};
        use reign::assets::{Animation, Joint, Skeleton, Transform3};
        let identity = Mat4::IDENTITY.cols;
        let up = Transform3 { translation: [0.0, 1.0, 0.0], ..Transform3::IDENTITY };
        let mut below = Mat4::IDENTITY;
        below.cols[3] = [0.0, -1.0, 0.0, 1.0];
        let skeleton = Skeleton {
            joints: vec![
                Joint {
                    name: "base".into(),
                    parent: None,
                    rest: Transform3::IDENTITY,
                    inverse_bind: identity,
                },
                Joint { name: "tip".into(), parent: Some(0), rest: up, inverse_bind: below.cols },
            ],
            root_transform: identity,
        };
        let s = std::f32::consts::FRAC_1_SQRT_2;
        let turn = Animation {
            name: "wave".into(),
            duration: 1.0,
            channels: vec![Channel {
                joint: 1,
                property: Property::Rotation,
                interpolation: Interpolation::Linear,
                times: vec![0.0, 1.0],
                values: vec![[0.0, 0.0, 0.0, 1.0], [0.0, 0.0, s, s]],
            }],
        };
        Mesh { skeleton: Some(skeleton), animations: vec![turn], ..Mesh::default() }
    }

    #[test]
    fn an_animator_poses_a_rigged_model_on_the_fixed_clock() {
        let mut scene = Scene::new();
        let id = scene.spawn("Arm");
        let mesh = arm();
        // No animator: the rest pose, all identity.
        let rest = pose(&scene, id, &mesh).unwrap();
        assert!(rest.iter().all(|m| *m == Mat4::IDENTITY));
        assert_eq!(pose(&scene, id, &Mesh::default()), None, "a rigid mesh");
        // Half a second in, the tip has turned 45°: a point a unit above
        // it swings left.
        scene.insert(id, Animator3D::default());
        let mut world = crate::World::new(scene);
        let behaviours = reign::behaviour::Behaviours::new();
        let schedule = crate::runtime::schedule();
        for _ in 0..crate::TICKS_PER_SECOND / 2 {
            world.step(Default::default(), &behaviours, &schedule);
        }
        let animator = world.scene.get::<Animator3D>(id).unwrap();
        assert_eq!(animator.time, 100 * crate::TICKS_PER_SECOND as u32 / 2);
        assert!((animator.seconds() - 0.5).abs() < 1e-6);
        let matrices = pose(&world.scene, id, &mesh).unwrap();
        let tip_top = matrices[1].transform_point(Vec3::new(0.0, 2.0, 0.0));
        let half = std::f32::consts::FRAC_PI_4;
        assert!(close(tip_top, Vec3::new(-half.sin(), 1.0 + half.cos(), 0.0)), "{tip_top:?}");
        // A clip that isn't there: the rest pose.
        world.scene.get_mut::<Animator3D>(id).unwrap().clip = "dance".into();
        assert!(pose(&world.scene, id, &mesh).unwrap().iter().all(|m| *m == Mat4::IDENTITY));
    }

    #[test]
    fn a_blended_clip_mixes_into_the_pose_by_its_weight() {
        let mut scene = Scene::new();
        let id = scene.spawn("Arm");
        let mesh = arm();
        // The wave at its start (no turn) blended half and half with the
        // wave half a second in (45°): 22.5°.
        scene.insert(
            id,
            Animator3D {
                clip: "wave".into(),
                blend: Some(Blended {
                    clip: "wave".into(),
                    weight: reign::assets::animator::WEIGHT_ONE / 2,
                    time: 100 * crate::TICKS_PER_SECOND as u32 / 2,
                }),
                ..Default::default()
            },
        );
        let matrices = pose(&scene, id, &mesh).unwrap();
        let tip_top = matrices[1].transform_point(Vec3::new(0.0, 2.0, 0.0));
        let angle = std::f32::consts::FRAC_PI_8;
        assert!(close(tip_top, Vec3::new(-angle.sin(), 1.0 + angle.cos(), 0.0)), "{tip_top:?}");
    }

    #[test]
    fn the_default_light_matches_the_renderers_sun() {
        let mut scene = Scene::new();
        let id = scene.spawn("Sun");
        scene.insert(id, DirectionalLight::default());
        let sun = scene_sun(&scene);
        assert_eq!(sun.color, Sun::default().color);
        // Within what 1/256ths can hold.
        assert!((sun.direction - Sun::default().direction).length() < 0.01);
    }

    /// Draws `scene` as Play does, headless; `None` where there's no GPU.
    fn frame(scene: &Scene) -> Option<Vec<u8>> {
        use reign::render::wgpu::TextureFormat;
        use reign::render::{Renderer, VIEW_HEIGHT, VIEW_WIDTH};
        let size = (VIEW_WIDTH, VIEW_HEIGHT);
        let mut renderer =
            match pollster::block_on(Renderer::headless(size, TextureFormat::Rgba8UnormSrgb)) {
                Ok(renderer) => renderer,
                Err(e) => {
                    eprintln!("No GPU adapter available ({e}): skipping a 3D test");
                    return None;
                }
            };
        let dir = std::env::temp_dir().join(format!("reign-3d-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = reign::assets::AssetDb::loose(&dir).expect("an empty asset folder");
        frame_with(&mut renderer, scene, &db)
    }

    fn frame_with(
        renderer: &mut reign::render::Renderer,
        scene: &Scene,
        db: &reign::assets::AssetDb,
    ) -> Option<Vec<u8>> {
        let mut sprites = crate::view::Sprites::default();
        sprites.draw_game(renderer, scene, Some(db), Color::BLACK);
        renderer.read_offscreen()
    }

    #[test]
    fn models_are_drawn_with_their_own_materials_unless_the_renderer_overrides() {
        use reign::assets::{AssetDb, Guid, Importer, Meta};
        use reign::render::wgpu::TextureFormat;
        use reign::render::{Renderer, VIEW_HEIGHT, VIEW_WIDTH};
        let size = (VIEW_WIDTH, VIEW_HEIGHT);
        let Ok(mut renderer) =
            pollster::block_on(Renderer::headless(size, TextureFormat::Rgba8UnormSrgb))
        else {
            eprintln!("No GPU adapter available: skipping a 3D test");
            return;
        };
        let dir = std::env::temp_dir().join(format!("reign-3d-own-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let meta = |file: &str, guid: Guid, importer: Importer| {
            std::fs::write(dir.join(format!("{file}.meta")), Meta { guid, importer }.to_ron())
                .unwrap();
        };
        // Two halves of a wall, each with its own .mtl material.
        std::fs::write(
            dir.join("wall.obj"),
            "mtllib wall.mtl\nv -2 -2 0\nv 0 -2 0\nv 0 2 0\nv -2 2 0\nv 2 -2 0\nv 2 2 0\n\
             usemtl red\nf 1 2 3 4\nusemtl green\nf 2 5 6 3\n",
        )
        .unwrap();
        std::fs::write(dir.join("wall.mtl"), "newmtl red\nKd 1 0 0\nnewmtl green\nKd 0 1 0\n")
            .unwrap();
        let (wall, mtl, blue) = (Guid(0x3e01), Guid(0x3e02), Guid(0x3e03));
        meta("wall.obj", wall, Importer::Mesh);
        meta("wall.mtl", mtl, Importer::Data);
        std::fs::write(
            dir.join("blue.material.ron"),
            "(shader: Unlit, base_color: (0, 0, 255, 255))",
        )
        .unwrap();
        meta("blue.material.ron", blue, Importer::Material);
        let db = AssetDb::loose(&dir).expect("assets load");

        let mut scene = Scene::new();
        let camera = scene.spawn("Camera");
        scene.insert(camera, Transform3D::at(FxVec3::from_units(0, 0, 5)));
        scene.insert(camera, Camera3D::default());
        // Light straight on, so both halves are lit evenly.
        let sun = scene.spawn("Sun");
        scene.insert(
            sun,
            DirectionalLight { direction: FxVec3::from_units(0, 0, -1), ..Default::default() },
        );
        let id = scene.spawn("Wall");
        scene.insert(id, Transform3D::default());
        scene.insert(id, MeshRenderer { mesh: Handle::new(wall), ..Default::default() });
        let Some(f) = frame_with(&mut renderer, &scene, &db) else { return };
        assert_eq!(dominant(&f, 320 - 40, 180), 'r', "the model's own red");
        assert_eq!(dominant(&f, 320 + 40, 180), 'g', "the model's own green");

        // A material on the renderer covers the whole model.
        scene.get_mut::<MeshRenderer>(id).unwrap().material = Handle::new(blue);
        let Some(f) = frame_with(&mut renderer, &scene, &db) else { return };
        assert_eq!(dominant(&f, 320 - 40, 180), 'b');
        assert_eq!(dominant(&f, 320 + 40, 180), 'b');
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn mesh_renderers_draw_obj_meshes_with_material_assets_and_3d_lights() {
        use reign::assets::{AssetDb, Guid, Importer, Meta, TextureSettings};
        use reign::render::wgpu::TextureFormat;
        use reign::render::{Renderer, VIEW_HEIGHT, VIEW_WIDTH};
        let size = (VIEW_WIDTH, VIEW_HEIGHT);
        let Ok(mut renderer) =
            pollster::block_on(Renderer::headless(size, TextureFormat::Rgba8UnormSrgb))
        else {
            eprintln!("No GPU adapter available: skipping a 3D test");
            return;
        };
        let dir = std::env::temp_dir().join(format!("reign-3d-assets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let meta = |file: &str, guid: Guid, importer: Importer| {
            std::fs::write(dir.join(format!("{file}.meta")), Meta { guid, importer }.to_ron())
                .unwrap();
        };
        let (quad, red, unlit, white) = (Guid(0x3d01), Guid(0x3d02), Guid(0x3d03), Guid(0x3d04));
        // A 4x4 quad facing +z, uv 0..1.
        std::fs::write(
            dir.join("quad.obj"),
            "v -2 -2 0\nv 2 -2 0\nv 2 2 0\nv -2 2 0\n\
             vt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nvn 0 0 1\n\
             f 1/1/1 2/2/1 3/3/1 4/4/1\n",
        )
        .unwrap();
        meta("quad.obj", quad, Importer::Mesh);
        // A 1x1 texture: the material's colour comes through its base map.
        let file = std::io::BufWriter::new(std::fs::File::create(dir.join("white.png")).unwrap());
        let mut png = png::Encoder::new(file, 1, 1);
        png.set_color(png::ColorType::Rgba);
        png.set_depth(png::BitDepth::Eight);
        png.write_header().unwrap().write_image_data(&[255, 255, 255, 255]).unwrap();
        meta("white.png", white, Importer::Texture(TextureSettings::default()));
        std::fs::write(
            dir.join("red.material.ron"),
            format!("(base_color: (255, 40, 40, 255), base_map: \"{white}\")"),
        )
        .unwrap();
        meta("red.material.ron", red, Importer::Material);
        std::fs::write(
            dir.join("unlit.material.ron"),
            "(shader: Unlit, base_color: (0, 0, 255, 255))",
        )
        .unwrap();
        meta("unlit.material.ron", unlit, Importer::Material);
        let db = AssetDb::loose(&dir).expect("assets load");

        let mut scene = Scene::new();
        let camera = scene.spawn("Camera");
        scene.insert(camera, Transform3D::at(FxVec3::from_units(0, 0, 5)));
        scene.insert(camera, Camera3D::default());
        // No sun or ambient: only the point light in front of the quad.
        let dark = scene.spawn("Dark");
        scene.insert(
            dark,
            DirectionalLight {
                intensity: Fx::ZERO,
                ambient: Rgba8::rgb(0, 0, 0),
                ..Default::default()
            },
        );
        let lamp = scene.spawn("Lamp");
        scene.insert(lamp, Transform3D::at(FxVec3::from_units(0, 0, 1)));
        scene.insert(lamp, Light3D { intensity: Fx::from_px(3), ..Default::default() });
        let wall = scene.spawn("Wall");
        scene.insert(wall, Transform3D::default());
        let renderer_of = |material| MeshRenderer {
            mesh: Handle::new(quad),
            material: Handle::new(material),
            ..Default::default()
        };
        scene.insert(wall, renderer_of(red));
        let Some(f) = frame_with(&mut renderer, &scene, &db) else { return };
        assert_eq!(dominant(&f, 320, 180), 'r', "lit red by the lamp");
        // The quad is 4 units wide at 5 away: well inside the view's edge.
        assert_eq!(dominant(&f, 5, 180), '-', "not a cube: the quad ends");

        // Light off: dark. Unlit: its own colour regardless.
        scene.get_mut::<Light3D>(lamp).unwrap().on = false;
        let Some(f) = frame_with(&mut renderer, &scene, &db) else { return };
        assert_eq!(dominant(&f, 320, 180), '-', "nothing lights it");
        scene.insert(wall, renderer_of(unlit));
        let Some(f) = frame_with(&mut renderer, &scene, &db) else { return };
        assert_eq!(dominant(&f, 320, 180), 'b', "unlit blue");

        // Two parts: the left half then the right, a material each.
        let two = Guid(0x3d05);
        std::fs::write(
            dir.join("two.obj"),
            "v -2 -2 0\nv 0 -2 0\nv 0 2 0\nv -2 2 0\nv 2 -2 0\nv 2 2 0\n\
             usemtl left\nf 1 2 3 4\nusemtl right\nf 2 5 6 3\n",
        )
        .unwrap();
        meta("two.obj", two, Importer::Mesh);
        std::fs::write(
            dir.join("green.material.ron"),
            "(shader: Unlit, base_color: (0, 255, 0, 255))",
        )
        .unwrap();
        let green = Guid(0x3d06);
        meta("green.material.ron", green, Importer::Material);
        let db = AssetDb::loose(&dir).expect("assets load");
        scene.insert(
            wall,
            MeshRenderer {
                mesh: Handle::new(two),
                material: Handle::new(unlit),
                // The first part green; the second falls back to `material`.
                materials: vec![Handle::new(green)],
                ..Default::default()
            },
        );
        let Some(f) = frame_with(&mut renderer, &scene, &db) else { return };
        assert_eq!(dominant(&f, 320 - 40, 180), 'g', "the left part's own material");
        assert_eq!(dominant(&f, 320 + 40, 180), 'b', "the right part's fallback");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Red, green or blue: whichever is strongest at the pixel.
    fn dominant(frame: &[u8], x: u32, y: u32) -> char {
        let i = ((y * reign::render::VIEW_WIDTH + x) * 4) as usize;
        let [r, g, b] = [frame[i], frame[i + 1], frame[i + 2]];
        if r > g && r > b {
            'r'
        } else if g > r && g > b {
            'g'
        } else if b > r && b > g {
            'b'
        } else {
            '-'
        }
    }

    fn cube(scene: &mut Scene, name: &str, at: FxVec3, scale: i32, color: Rgba8, z: i32) {
        let id = scene.spawn(name);
        scene.transform_mut(id).unwrap().z = z;
        scene.insert(
            id,
            Transform3D {
                position: at,
                scale: FxVec3::from_units(scale, scale, scale),
                ..Default::default()
            },
        );
        scene.insert(id, MeshRenderer { shape: Shape::Cube, color, ..Default::default() });
    }

    #[test]
    fn meshes_are_drawn_through_the_scenes_camera_and_layered_by_z() {
        let mut scene = Scene::new();
        let camera = scene.spawn("Camera");
        scene.insert(camera, Transform3D::at(FxVec3::from_units(0, 0, 5)));
        scene.insert(camera, Camera3D::default());
        // Same z: the near red cube hides the big far green one by depth.
        cube(&mut scene, "Near", FxVec3::from_units(0, 0, 2), 1, Rgba8::rgb(255, 0, 0), 0);
        cube(&mut scene, "Far", FxVec3::from_units(0, 0, -4), 6, Rgba8::rgb(0, 255, 0), 0);
        let Some(f) = frame(&scene) else { return };
        assert_eq!(dominant(&f, 320, 180), 'r', "the near cube in front");
        assert_eq!(dominant(&f, 320 + 100, 180), 'g', "the far cube round it");
        assert_eq!(dominant(&f, 2, 2), '-', "the black background");

        // A higher z draws over a lower one, however far away it is.
        let far = scene.ids().find(|&o| scene.name(o) == Some("Far")).unwrap();
        scene.transform_mut(far).unwrap().z = 1;
        let Some(f) = frame(&scene) else { return };
        assert_eq!(dominant(&f, 320, 180), 'g', "the far cube's layer is in front");
    }

    #[test]
    fn bounding_spheres_grow_with_scale_and_skip_flat_objects() {
        let mut scene = Scene::new();
        let flat = scene.spawn("Flat");
        assert_eq!(bounding_sphere(&scene, flat), None);
        let big = scene.spawn("Big");
        scene.insert(
            big,
            Transform3D {
                position: FxVec3::from_units(1, 2, 3),
                scale: FxVec3::from_units(1, 4, 1),
                ..Default::default()
            },
        );
        scene.insert(big, MeshRenderer { shape: Shape::Sphere, ..Default::default() });
        let (centre, radius) = bounding_sphere(&scene, big).unwrap();
        assert_eq!(centre, [1.0, 2.0, 3.0]);
        assert!((radius - 2.0).abs() < 1e-5, "{radius}");
        let empty = scene.spawn("Camera");
        scene.insert(empty, Camera3D::default());
        assert_eq!(bounding_sphere(&scene, empty), None, "no Transform3D, no mesh");
    }

    #[test]
    fn lines_behind_the_camera_are_cut_where_they_cross() {
        let camera = RenderCamera {
            eye: Vec3::new(0.0, 0.0, 5.0),
            target: Vec3::ZERO,
            ..Default::default()
        };
        let vp = camera.view_projection(reign::render::VIEW_ASPECT);
        assert!(clip_line(&vp, Vec3::new(0.0, 0.0, 6.0), Vec3::new(1.0, 0.0, 7.0)).is_none());
        let (a, b) = clip_line(&vp, Vec3::new(-1.0, 0.0, 0.0), Vec3::new(1.0, 0.0, 0.0)).unwrap();
        assert!(a.0 < 320.0 && b.0 > 320.0 && (a.1 - 180.0).abs() < 0.01);
        // From in front to behind: kept, and finite.
        let (a, b) = clip_line(&vp, Vec3::ZERO, Vec3::new(0.0, 1.0, 10.0)).unwrap();
        assert_eq!(a, (320.0, 180.0));
        assert!(b.0.is_finite() && b.1.is_finite());
    }

    #[test]
    fn scale_handles_multiply_the_start_and_never_squash_flat() {
        let start = Transform3D {
            position: FxVec3::from_units(1, 2, 3),
            scale: FxVec3::new(Fx::from_px(2), Fx::ONE, -Fx::ONE),
            ..Default::default()
        };
        let uniform = scaled(&start, [1.5; 3]);
        assert_eq!(uniform.scale.to_f32(), [3.0, 1.5, -1.5]);
        assert_eq!(uniform.position, start.position, "only the scale changes");
        let one = scaled(&start, [1.0, 0.5, 1.0]);
        assert_eq!(one.scale.to_f32(), [2.0, 0.5, -1.0]);
        // Dragged through zero: the smallest scale, keeping its sign.
        let squashed = scaled(&start, [-3.0, 0.0, 0.0]);
        let min = fx(MIN_SCALE).to_f32();
        assert_eq!(squashed.scale.to_f32(), [min, min, -min]);
        assert!(min > 0.0);
        // An untouched axis keeps even a zero scale.
        let flat = Transform3D { scale: FxVec3::ZERO, ..Default::default() };
        assert_eq!(scaled(&flat, [2.0, 1.0, 1.0]).scale.to_f32(), [min, 0.0, 0.0]);
    }

    #[test]
    fn local_axes_turn_with_the_object_and_its_parents() {
        let mut scene = Scene::new();
        let parent = scene.spawn("Parent");
        scene.insert(
            parent,
            Transform3D { rotation: FxVec3::from_units(0, 90, 0), ..Default::default() },
        );
        let child = scene.spawn_child(parent, "Child");
        scene.insert(
            child,
            Transform3D { scale: FxVec3::from_units(3, 1, 2), ..Default::default() },
        );
        let [x, y, z] = world_axes(&scene, child).map(|[a, b, c]| Vec3::new(a, b, c));
        // A quarter turn about y: x to -z, z to +x; scale divided out.
        assert!(close(x, Vec3::new(0.0, 0.0, -1.0)), "{x:?}");
        assert!(close(y, Vec3::Y), "{y:?}");
        assert!(close(z, Vec3::X), "{z:?}");
    }

    fn picked(scene: &Scene, origin: [f32; 3], dir: [f32; 3]) -> Option<&str> {
        let id = pick(scene, origin, dir, &mut PickMeshes::default(), None)?;
        scene.name(id)
    }

    #[test]
    fn clicks_pick_the_nearest_mesh_they_hit() {
        let mut scene = Scene::new();
        let white = Rgba8::WHITE;
        // Overlapping along the view: the big one further away.
        cube(&mut scene, "Far", FxVec3::from_units(0, 0, -3), 4, white, 0);
        cube(&mut scene, "Near", FxVec3::from_units(0, 0, 0), 1, white, 0);
        let eye = [0.0, 0.0, 10.0];
        assert_eq!(picked(&scene, eye, [0.0, 0.0, -1.0]), Some("Near"));
        // Past the near cube's edge but within the far one's.
        assert_eq!(picked(&scene, [0.8, 0.0, 10.0], [0.0, 0.0, -1.0]), Some("Far"));
        // Empty space, and looking away.
        assert_eq!(picked(&scene, [5.0, 5.0, 10.0], [0.0, 0.0, -1.0]), None);
        assert_eq!(picked(&scene, eye, [0.0, 0.0, 1.0]), None);
        // The sphere's corner, inside its bounding sphere, is empty too.
        let ball = scene.spawn("Ball");
        scene.insert(ball, Transform3D::at(FxVec3::from_units(10, 0, 0)));
        scene.insert(ball, MeshRenderer { shape: Shape::Sphere, ..Default::default() });
        assert_eq!(picked(&scene, [10.45, 0.45, 10.0], [0.0, 0.0, -1.0]), None);
        assert_eq!(picked(&scene, [10.2, 0.2, 10.0], [0.0, 0.0, -1.0]), Some("Ball"));
        // Inactive objects can't be clicked.
        let near = scene.ids().find(|&o| scene.name(o) == Some("Near")).unwrap();
        scene.object_mut(near).unwrap().active = false;
        assert_eq!(picked(&scene, eye, [0.0, 0.0, -1.0]), Some("Far"));
    }

    #[test]
    fn picking_sees_parents_and_objects_without_meshes() {
        let mut scene = Scene::new();
        let parent = scene.spawn("Parent");
        scene.insert(
            parent,
            Transform3D {
                position: FxVec3::from_units(5, 0, 0),
                rotation: FxVec3::from_units(0, 45, 0),
                scale: FxVec3::from_units(2, 2, 2),
            },
        );
        let child = scene.spawn_child(parent, "Child");
        scene.insert(child, Transform3D::at(FxVec3::from_units(0, 1, 0)));
        scene.insert(child, MeshRenderer::default());
        // The child's cube is two units wide at (5, 2, 0).
        assert_eq!(picked(&scene, [5.0, 2.0, 10.0], [0.0, 0.0, -1.0]), Some("Child"));
        assert_eq!(picked(&scene, [5.0, 0.3, 10.0], [0.0, 0.0, -1.0]), Some("Parent"));
        // The parent has no mesh: a small sphere at its centre.
        assert_eq!(picked(&scene, [5.0, -0.8, 10.0], [0.0, 0.0, -1.0]), None);
        let camera = scene.spawn("Camera");
        scene.insert(camera, Transform3D::at(FxVec3::from_units(-5, 0, 0)));
        scene.insert(camera, Camera3D::default());
        assert_eq!(picked(&scene, [-5.1, 0.0, 10.0], [0.0, 0.0, -1.0]), Some("Camera"));
    }
}
