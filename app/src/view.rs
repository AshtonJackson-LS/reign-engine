//! Drawing a scene: sprites, images, tilemaps, trails and 3D meshes back to
//! front, then particle effects over them, from the first camera. The editor's Play and
//! edit views and the exported game all draw through here, so a game looks
//! the same everywhere.

use std::collections::HashMap;

use reign::assets::lighting::compose_material;
use reign::assets::{AssetDb, Guid, Handle, RgbaImage, SpriteSheet, Texture};
use reign::render::{
    Color, Light, Lighting, MaterialId, MeshId, Renderer, TextureId, VIEW_HEIGHT, VIEW_WIDTH, Vec3,
};
use reign::scene::{ObjectId, Rgba8, Scene, Transform};

use crate::components::{
    AmbientLight, Animator, Camera, Image, Light2D, SpriteRenderer, Text, TilemapRenderer,
    TrailRenderer,
};
use crate::font::glyph_rect;
use crate::particles::SceneParticles;
use crate::physics::TILE;
use crate::scene3d::{self, Light3D, MeshRenderer, Shape};
use crate::trail;

/// The colour behind everything, from Project Settings' `background`.
pub fn background(rgb: [u8; 3]) -> Color {
    Color::rgb8(rgb[0], rgb[1], rgb[2])
}

/// The first camera's view: the world pixel at its top-left, and how much
/// it zooms (1 is 100%). With no camera, the world's origin at 100%.
pub fn camera_view(scene: &Scene) -> ((f32, f32), f32) {
    scene
        .iter::<Camera>()
        .min_by_key(|(id, camera)| (std::cmp::Reverse(camera.priority), *id))
        .map(|(id, camera)| {
            let p = scene.world_position(id);
            let zoom = camera.scale();
            let (w, h) = (VIEW_WIDTH as f32 / zoom, VIEW_HEIGHT as f32 / zoom);
            ((p.x.to_f32() - w / 2.0, p.y.to_f32() - h / 2.0), zoom)
        })
        .unwrap_or(((0.0, 0.0), 1.0))
}

/// A particle effect for a 3D system, saying once in the log why one won't load.
fn load_effect(
    db: &AssetDb,
    h: Handle<reign::assets::ParticleEffect>,
) -> Option<std::sync::Arc<reign::assets::ParticleEffect>> {
    if h.is_none() {
        return None;
    }
    db.load(h).map_err(|e| log::warn!("particle effect {}: {e}", h.guid)).ok()
}

/// A one-unit square facing +z, for particles.
fn particle_quad() -> reign::render::MeshData {
    let mut quad = reign::render::MeshData::default();
    let corners = [
        Vec3::new(-0.5, -0.5, 0.0),
        Vec3::new(0.5, -0.5, 0.0),
        Vec3::new(0.5, 0.5, 0.0),
        Vec3::new(-0.5, 0.5, 0.0),
    ];
    quad.quad(corners, Vec3::Z);
    quad
}

/// A soft round glow, white, fading out from the middle: `Glow` particles.
fn glow_image() -> (Vec<u8>, u32) {
    const SIDE: u32 = 64;
    let mut rgba = Vec::with_capacity((SIDE * SIDE * 4) as usize);
    for y in 0..SIDE {
        for x in 0..SIDE {
            let d = |v: u32| (v as f32 + 0.5) / SIDE as f32 * 2.0 - 1.0;
            let r = (d(x) * d(x) + d(y) * d(y)).sqrt();
            let a = (1.0 - r).clamp(0.0, 1.0);
            rgba.extend([255, 255, 255, (a * a * 255.0) as u8]);
        }
    }
    (rgba, SIDE)
}

/// The colour spray is drawn in under `sun`: lit by it, as high as it is,
/// and by the sky's ambient light. Spray is presentation only.
fn spray_tint(sun: &reign::render::Sun) -> Color {
    let high = (-sun.direction.normalize().y).max(0.0).powf(0.25);
    let k = (sun.intensity * high).min(1.5) * 0.75;
    let a = &sun.ambient;
    let c = |s: f32, amb: f32| (s * k + amb * 0.9).clamp(0.0, 1.0);
    Color { r: c(sun.color.r, a.r), g: c(sun.color.g, a.g), b: c(sun.color.b, a.b), a: 1.0 }
}

/// The batch key that marks a mesh item as an object's foliage.
const FOLIAGE: u64 = u64::MAX;
/// ... and as an object's 3D particles.
const PARTICLES_3D: u64 = u64::MAX - 1;
/// The batch key that marks a mesh item as an object's terrain.
const TERRAIN: u64 = u64::MAX - 2;
/// ... and as an object's ocean.
const OCEAN: u64 = u64::MAX - 3;
/// ... and as an object's decal.
const DECAL: u64 = u64::MAX - 4;
/// The batch key that marks a 2D item as the blades of an object's
/// [`crate::Foliage2D`] that stand in front.
const GRASS_FRONT: u64 = 1;

/// What a [`SpriteRenderer`] draws: the sheet, the rectangle of its texture
/// (x, y, w, h in texels) and the pivot in that rectangle.
pub struct Frame {
    pub sheet: std::sync::Arc<SpriteSheet>,
    pub rect: [u32; 4],
    pub pivot: [i32; 2],
}

/// How an object's world rotation and scale turn and stretch the sprites
/// it draws, about its position: presentation only.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    /// Degrees, clockwise on screen.
    pub degrees: f32,
    /// A negative axis mirrors.
    pub scale: (f32, f32),
}

impl Look {
    pub fn of(world: &reign::scene::WorldTransform) -> Look {
        Look { degrees: world.rotation.to_f32(), scale: world.scale.to_f32() }
    }

    /// Turns and stretches the sprite queued last about `pivot` (world
    /// pixels). Neither turned nor stretched, it's left exactly as queued.
    pub fn turn(self, r: &mut Renderer, pivot: (f32, f32)) {
        r.turn_sprite(self.degrees, self.scale, pivot);
    }
}

/// The sprite an object shows right now: the frame its [`Animator`] is on,
/// else the sprite its renderer names. An animation's frames come from
/// the clip's own sheet: cell `n` of the clip's row in a sheet with a grid,
/// else the sheet's `n`th sprite.
pub fn current_frame(
    db: &AssetDb,
    sr: &SpriteRenderer,
    animator: Option<&Animator>,
) -> Option<Frame> {
    if let Some(animator) = animator
        && let Ok(clip) = db.load(animator.clip)
        && let Some(frame) = clip.frames.get(animator.frame(&clip) as usize)
    {
        let handle = if clip.sheet.is_none() { sr.sheet } else { clip.sheet };
        if let Ok(sheet) = db.load(handle) {
            let found = match sheet.grid {
                Some(grid) if frame.cell < grid.columns && clip.row < grid.rows => {
                    Some((grid.cell_rect(frame.cell, clip.row), sheet.cell_pivot))
                }
                Some(_) => None,
                None => sheet.sprites.get(frame.cell as usize).map(|s| (s.rect, s.pivot)),
            };
            if let Some((rect, pivot)) = found {
                return Some(Frame { sheet, rect, pivot });
            }
        }
    }
    let sheet = db.load(sr.sheet).ok()?;
    let sprite =
        if sr.sprite.is_empty() { sheet.sprites.first() } else { sheet.sprite(&sr.sprite) }?;
    let (rect, pivot) = (sprite.rect, sprite.pivot);
    Some(Frame { sheet, rect, pivot })
}

/// What a texture's material was last packed from, so it is made again only
/// when the texture, its normal map or its light mask changes.
#[derive(Clone, Debug, PartialEq, Eq)]
struct MaterialKey {
    color: u32,
    normal: Option<(Guid, u32)>,
    mask: Option<(Guid, u32)>,
}

/// The normal map and light mask of a sheet, packed into the one image the
/// renderer shades with, if it has either and they are the texture's size.
pub fn sheet_material(db: &AssetDb, sheet: &SpriteSheet) -> Option<RgbaImage> {
    if sheet.normal.is_none() && sheet.light_mask.is_none() {
        return None;
    }
    let albedo = db.load(sheet.texture).ok()?;
    let size = (albedo.image.width, albedo.image.height);
    let load = |handle: Handle<Texture>| {
        if handle.is_none() {
            return None;
        }
        match db.load(handle) {
            Ok(t) if (t.image.width, t.image.height) == size => Some(t),
            Ok(t) => {
                log::warn!(
                    "{handle:?} is {}x{} but its texture is {}x{}: ignored",
                    t.image.width,
                    t.image.height,
                    size.0,
                    size.1
                );
                None
            }
            Err(e) => {
                log::warn!("{handle:?}: {e}");
                None
            }
        }
    };
    let (normal, mask) = (load(sheet.normal), load(sheet.light_mask));
    if normal.is_none() && mask.is_none() {
        return None;
    }
    Some(compose_material(
        &albedo.image,
        normal.as_ref().map(|t| &t.image),
        mask.as_ref().map(|t| &t.image),
    ))
}

fn material_key(db: &AssetDb, sheet: &SpriteSheet) -> MaterialKey {
    let version = |h: Handle<Texture>| (!h.is_none()).then(|| (h.guid, db.version(h.guid)));
    MaterialKey {
        color: db.version(sheet.texture.guid),
        normal: version(sheet.normal),
        mask: version(sheet.light_mask),
    }
}

/// What a mesh material was made from.
type MaterialKey3D = (u32, scene3d::MaterialMaps);

/// Textures uploaded to the renderer, kept across frames and replaced when
/// their asset reloads.
#[derive(Default)]
pub struct Sprites {
    /// Each floating body's splash count when last drawn, and the bursts
    /// of spray playing (where, and the particles).
    splash_seen: HashMap<ObjectId, u32>,
    splashes: Vec<(reign::render::Mat4, crate::particles3d::Emitter)>,
    splash_clock: Option<std::time::Instant>,
    /// Where moving floating things have been, for their wakes.
    wakes: crate::ocean::Wakes,
    /// Wind-blown and shore spray over the ocean, the lacy image its foam
    /// patches are drawn with and the light it's tinted by (all
    /// presentation only).
    spray: crate::ocean_spray::Spray,
    spray_patch: Option<TextureId>,
    spray_tint: Option<Color>,
    /// Captures reflection probes again whenever the 3D scene changes: for
    /// the editor's stopped scene, where things are moved by hand. A game
    /// leaves it off; its probes capture once (or every frame, realtime).
    pub refresh_probes_on_change: bool,
    /// The game camera's zoom while drawing its frame, which text on
    /// `screen` undoes to keep its size; `None` (the editor's Scene view)
    /// zooms it with everything else.
    screen_zoom: Option<f32>,
    /// A hash of the 3D scene the probes were last captured with.
    probe_scene: Option<u64>,
    /// By asset, with the version that was uploaded.
    textures: HashMap<Guid, (u32, TextureId)>,
    /// By texture, what its material was packed from.
    materials: HashMap<Guid, MaterialKey>,
    /// The scene's particle effects.
    particles: SceneParticles,
    /// The [`crate::World::scenes_entered`] the particles belong to.
    scene: Option<u32>,
    /// The built-in shapes, uploaded the first time one is drawn.
    shapes: HashMap<Shape, MeshId>,
    /// Mesh assets, with the version uploaded.
    meshes: HashMap<Guid, (u32, MeshId)>,
    /// Material assets: the version and the textures they were made with.
    materials3d: HashMap<Guid, (MaterialKey3D, MaterialId)>,
    /// Textures read as data (normal maps), with the version uploaded.
    data_textures: HashMap<Guid, (u32, TextureId)>,
    /// Material textures uploaded BC7-compressed, by texture and whether
    /// it's colour, with the version uploaded; `None` where it couldn't be
    /// compressed and drew uncompressed instead.
    bc7_textures: HashMap<crate::texture_cache::Key, (u32, Option<TextureId>)>,
    /// A model's own materials, by the model and the material's number.
    model_materials: HashMap<(Guid, usize), (MaterialKey3D, MaterialId)>,
    /// Images inside a model, by the model, the image's number and whether
    /// it's data (a normal map), with the model's version they came from.
    model_images: HashMap<(Guid, usize, bool), (u32, TextureId)>,
    /// The Material tab preview's material, made again on every change.
    preview_material: Option<MaterialId>,
    /// The scene's playing 3D particle effects.
    particles3d: crate::particles3d::SceneParticles3D,
    /// The quad 3D particles are drawn with, the soft glow image for
    /// `Glow` effects, and their materials by (texture, additive, glow).
    particle_quad: Option<MeshId>,
    glow: Option<TextureId>,
    particle_materials: HashMap<(Guid, bool, bool), MaterialId>,
    /// Each foliage object's placed copies, with what they were placed from.
    foliage: HashMap<ObjectId, crate::foliage::Placed>,
    /// What copies that snap to the ground stand on.
    ground: crate::foliage::Ground,
    /// Each terrain's mesh, with a key for what it was made from.
    terrains: HashMap<ObjectId, (u64, MeshId)>,
    /// Simplified meshes for levels of detail: by model (or shape) and
    /// detail, with the model's version they were made from. `None`: the
    /// full mesh draws (simplifying gained too little).
    lods: HashMap<crate::lod::LodKey, (u32, Option<MeshId>)>,
    /// The threads making them, started with the first.
    lod_builder: Option<crate::lod::LodBuilder>,
    /// The mesh renderers' stamp and the asset database's generation the
    /// last preload looked at.
    preloaded: Option<(u64, u64)>,
    /// Where foliage benders have been lately, for the flattened grass
    /// they leave behind.
    trails: crate::wind::Trails,
    /// The sway of each material asset with a `wind`, by its renderer id.
    material_winds: HashMap<MaterialId, crate::wind::SwaySettings>,
    /// 2D grass blades and the springs of interactive 2D plants.
    foliage2d: crate::foliage2d::Foliage2DState,
    /// The wind's clock in seconds, when it isn't real time (a frame drawn
    /// without a window, `seconds` into the game).
    pub wind_time: Option<f32>,
    /// Where a [`crate::DayNightCycle`] had the light coming from when the
    /// reflection probes were last captured: they're captured again once
    /// it has moved a few degrees.
    probe_light: Option<Vec3>,
    /// Decals' materials made from a texture alone, by the texture, and
    /// the soft splat a decal with neither projects.
    decal_materials: Vec<(TextureId, MaterialId)>,
    splat: Option<TextureId>,
    /// The resident drawer's CPU half: every mesh renderer's resolved
    /// mesh, materials and world matrix, kept until the scene changes.
    resident: Resident,
}

/// What it takes to draw one [`MeshRenderer`], worked out once and kept
/// while nothing it came from changes.
#[cfg_attr(test, derive(Debug))]
struct ResidentEntry {
    id: ObjectId,
    /// The renderer it was worked out from.
    renderer: MeshRenderer,
    /// Where it sorts among the frame's draws (see `draw_objects`).
    z: i32,
    batch: u64,
    /// The slots (see [`Resident::locals`]) of the object and then of each
    /// ancestor, nearest first.
    chain: Vec<u32>,
    model: reign::render::Mat4,
    /// Each submesh with its material; empty when it's drawn the slow
    /// way, every frame (levels of detail, or a rigged model's pose).
    parts: Vec<(usize, MaterialId)>,
    mesh: MeshId,
    tint: Color,
    flags: reign::render::MeshFlags,
    /// Its [`scene3d::LodGroup`]'s levels, resolved, when it has one.
    lod: Option<Box<EntryLod>>,
    /// How it sways in the wind, when it has a [`crate::WindSway`] or a
    /// material with `wind`.
    plant: Option<Box<Plant>>,
}

/// Where and how far a resident renderer sways: everything the GPU needs
/// but the wind, worked out once.
#[cfg_attr(test, derive(Debug))]
struct Plant {
    /// Its [`crate::WindSway`]'s object and settings, and where that
    /// object is in the entry's `chain`.
    owner: Option<(ObjectId, usize, crate::wind::SwaySettings)>,
    /// What it bends about, in the world: the `WindSway`'s object's origin,
    /// or its own.
    pivot: Vec3,
    /// How far up its mesh reaches above `pivot` (with an owner, as far as
    /// any of the owner's renderers reach), in world units.
    reach: f32,
    /// How far up its own mesh reaches, and that mesh's bounding sphere.
    own_reach: f32,
    bounds: (Vec3, f32),
    /// World units per unit of a set `height`: the owner's (or its own)
    /// scale along its up.
    scale: f32,
}

impl Plant {
    /// The sway of a part drawn with `material`, which may have a wind of
    /// its own (the owner's comes first), and whether benders push it.
    fn sway(
        &self,
        material: Option<&crate::wind::SwaySettings>,
    ) -> Option<(reign::render::Sway, bool)> {
        let s = self.owner.as_ref().map(|o| o.2).or(material.copied())?;
        if !s.moves() {
            return None;
        }
        let height = if s.height > 0.0 { s.height * self.scale } else { self.reach };
        Some((s.at(self.pivot, height), s.interactive))
    }

    /// Where it bends about now that `model` (its own world matrix) moved.
    fn place(
        &mut self,
        locals: &[Option<scene3d::Transform3D>],
        chain: &[u32],
        model: &reign::render::Mat4,
    ) {
        let owner_model = match &self.owner {
            Some((_, k, _)) if locals[chain[*k] as usize].is_some() => {
                Resident::world(locals, &chain[*k..])
            }
            _ => *model,
        };
        self.pivot = owner_model.transform_point(Vec3::ZERO);
        self.scale = owner_model.transform_vector(Vec3::Y).length();
        self.own_reach = crate::wind::reach_above(model, self.bounds, self.pivot).max(1e-3);
    }
}

/// Levels of detail are chosen unless `REIGN_LOD=0` (to compare).
fn lod_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("REIGN_LOD").map_or(true, |v| v != "0"))
}

/// Unity's LOD bias: screen shares are multiplied by it before levels are
/// picked, so above 1 keeps detail further away and below 1 drops it
/// sooner. `REIGN_LOD_BIAS`, 1 by default.
fn lod_bias() -> f32 {
    static BIAS: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *BIAS.get_or_init(|| {
        std::env::var("REIGN_LOD_BIAS").ok().and_then(|v| v.parse().ok()).unwrap_or(1.0)
    })
}

/// `REIGN_LOD_FORCE=n` draws every object at level `n` (0 is the most
/// detailed), like Unity's ForceLOD: for looking at the simplified meshes.
fn lod_force() -> Option<usize> {
    static FORCE: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
    *FORCE.get_or_init(|| std::env::var("REIGN_LOD_FORCE").ok().and_then(|v| v.parse().ok()))
}

/// A resident object's levels of detail.
#[cfg_attr(test, derive(Debug))]
struct EntryLod {
    /// Most detailed first.
    levels: Vec<LodPick>,
    /// The full mesh's bounding sphere in the model, and in the world.
    local: (Vec3, f32),
    world: (Vec3, f32),
}

/// One level: the screen share (0 to 1) it's used from, and what it draws.
#[cfg_attr(test, derive(Debug))]
struct LodPick {
    min_share: f32,
    mesh: MeshId,
    parts: Vec<(usize, MaterialId)>,
    /// A simplified mesh still being made: `mesh` is the full one till then.
    waiting: Option<crate::lod::LodKey>,
}

impl EntryLod {
    fn place(local: (Vec3, f32), model: &reign::render::Mat4) -> (Vec3, f32) {
        let stretch = [Vec3::X, Vec3::Y, Vec3::Z]
            .map(|a| model.transform_vector(a).length())
            .into_iter()
            .fold(0.0, f32::max);
        (model.transform_point(local.0), local.1 * stretch)
    }

    /// The level to draw seen from `camera`; `None` when it's too small.
    fn pick(&self, camera: &reign::render::Camera3D) -> Option<&LodPick> {
        if let Some(n) = lod_force() {
            return self.levels.get(n).or(self.levels.last());
        }
        let share = camera.screen_share(self.world.0, self.world.1) * lod_bias();
        self.levels.iter().find(|l| share >= l.min_share)
    }
}

type ResidentKey = (u64, u64, u64, (u64, u64, u8));

/// Every [`MeshRenderer`]'s [`ResidentEntry`], with what they were made
/// from. An entry is worked out again when its renderer, its object or an
/// ancestor changes; all of them when levels of detail, wind sways or
/// assets do. World matrices are recomputed only for objects whose own or
/// an ancestor's [`scene3d::Transform3D`] changed.
#[derive(Default)]
struct Resident {
    /// The levels of detail's and wind sways' content stamps, the asset
    /// generation, and what [`crate::seat::look`] goes by: the seats' and
    /// seat views' stamps and this machine's seat.
    key: Option<ResidentKey>,
    /// [`Scene::object_stamps`], and the renderers' and transforms' stamps.
    objects: Vec<u64>,
    renderers: u64,
    transforms: u64,
    /// Each active object's transform, at its id's index.
    locals: Vec<Option<scene3d::Transform3D>>,
    /// By object.
    entries: Vec<ResidentEntry>,
    /// The entries in the order they're drawn: their `z`, `batch` and
    /// object, and where each is in `entries`.
    order: Vec<(i32, u64, ObjectId, u32)>,
    /// Some entry sways and is pushed aside by benders.
    interactive: bool,
}

impl Resident {
    /// The world matrix from a chain of [`Resident::locals`] (self first).
    fn world(locals: &[Option<scene3d::Transform3D>], chain: &[u32]) -> reign::render::Mat4 {
        let mut m = reign::render::Mat4::IDENTITY;
        for local in chain.iter().rev().filter_map(|&i| locals[i as usize].as_ref()) {
            m = m * local.local_matrix();
        }
        m
    }

    /// Takes in the scene's transforms and moves the entries they move.
    /// Whether any of those sways (see [`Resident::bend_together`]).
    fn move_entries(&mut self, scene: &Scene) -> bool {
        let slots = scene.object_stamps().len();
        self.locals.resize(slots.max(self.locals.len()), None);
        let (mut changed, mut seen) = (vec![false; self.locals.len()], vec![false; slots]);
        let mut any = false;
        for (id, t) in scene.iter::<scene3d::Transform3D>() {
            let i = id.index as usize;
            seen[i] = true;
            if self.locals[i].as_ref() != Some(t) {
                self.locals[i] = Some(t.clone());
                changed[i] = true;
                any = true;
            }
        }
        // Those gone, or not active any more.
        for (i, local) in self.locals.iter_mut().enumerate() {
            if local.is_some() && !seen.get(i).is_some_and(|&s| s) {
                *local = None;
                changed[i] = true;
                any = true;
            }
        }
        let mut plants = false;
        if !any {
            return plants;
        }
        let locals = &self.locals;
        for e in &mut self.entries {
            if e.chain.iter().any(|&c| changed[c as usize]) {
                e.model = Resident::world(locals, &e.chain);
                if let Some(lod) = &mut e.lod {
                    lod.world = EntryLod::place(lod.local, &e.model);
                }
                if let Some(plant) = &mut e.plant {
                    plant.place(locals, &e.chain, &e.model);
                    plants = true;
                }
            }
        }
        plants
    }

    /// After entries came, went or changed: how plants bend together, and
    /// the drawing order.
    fn settle(&mut self, winds: &HashMap<MaterialId, crate::wind::SwaySettings>) {
        self.bend_together();
        self.interactive = false;
        for e in &mut self.entries {
            if let Some(plant) = &mut e.plant {
                if let Some((_, _, s)) = &plant.owner {
                    self.interactive |= s.interactive && s.moves();
                } else {
                    self.interactive |=
                        e.parts.iter().any(|(_, m)| winds.get(m).is_some_and(|w| w.interactive));
                }
            }
        }
        self.order.clear();
        let place = |(i, e): (usize, &ResidentEntry)| (e.z, e.batch, e.id, i as u32);
        self.order.extend(self.entries.iter().enumerate().map(place));
        self.order.sort_unstable();
    }
}

impl Resident {
    /// A WindSway's renderers bend as one plant, as tall as the tallest.
    fn bend_together(&mut self) {
        let mut tallest: HashMap<ObjectId, f32> = HashMap::new();
        for e in &self.entries {
            if let Some(Plant { owner: Some((o, ..)), own_reach, .. }) = e.plant.as_deref() {
                let top = tallest.entry(*o).or_insert(0.0);
                *top = top.max(*own_reach);
            }
        }
        for plant in self.entries.iter_mut().filter_map(|e| e.plant.as_deref_mut()) {
            let together = plant.owner.as_ref().and_then(|(o, ..)| tallest.get(o));
            plant.reach = together.copied().unwrap_or(plant.own_reach);
        }
    }
}

/// How a renderer drawn the slow way (posed, or not resident) sways: by
/// its [`crate::WindSway`] (or one above it), else by its part's
/// `material` wind, about the sway's object's origin.
fn plant_sway(
    r: &Renderer,
    scene: &Scene,
    id: ObjectId,
    mesh: MeshId,
    model: &reign::render::Mat4,
    material: Option<&crate::wind::SwaySettings>,
) -> Option<(reign::render::Sway, bool)> {
    let owner = crate::wind::sway_owner(scene, id);
    let s = owner.map(|(_, w)| crate::wind::SwaySettings::of(w)).or(material.copied())?;
    if !s.moves() {
        return None;
    }
    let at = owner.map_or(*model, |(o, _)| scene3d::world_matrix(scene, o));
    let pivot = at.transform_point(Vec3::ZERO);
    let height = if s.height > 0.0 {
        s.height * at.transform_vector(Vec3::Y).length()
    } else {
        let bounds = r.mesh_bounds(mesh).unwrap_or((Vec3::ZERO, 1.0));
        crate::wind::reach_above(model, bounds, pivot)
    };
    Some((s.at(pivot, height), s.interactive))
}

impl Sprites {
    /// Brings [`Sprites::resident`] up to date with `scene`.
    fn refresh_resident(&mut self, r: &mut Renderer, scene: &Scene, db: &AssetDb) {
        let _t = reign::profile::scope("draw: mesh list");
        let key = (
            scene.content_stamp::<scene3d::LodGroup>(),
            scene.content_stamp::<crate::WindSway>(),
            db.generation(),
            (
                scene.content_stamp::<crate::seat::PlayerSeat>(),
                scene.content_stamp::<crate::seat::SeatView>(),
                crate::seat::local_seat(),
            ),
        );
        let all = self.resident.key != Some(key);
        let objects = scene.object_stamps();
        let renderers = scene.content_stamp::<MeshRenderer>();
        let transforms = scene.content_stamp::<scene3d::Transform3D>();
        let same_objects = self.resident.objects == objects;
        if all || !same_objects || self.resident.transforms != transforms {
            if self.resident.move_entries(scene) {
                self.resident.bend_together();
            }
            self.resident.transforms = transforms;
        }
        if !all && same_objects && self.resident.renderers == renderers {
            return;
        }
        let was = std::mem::replace(&mut self.resident.objects, objects.to_vec());
        let touched = |&i: &u32| was.get(i as usize) != objects.get(i as usize);
        self.resident.key = Some(key);
        self.resident.renderers = renderers;
        let mut old = std::mem::take(&mut self.resident.entries).into_iter().peekable();
        let mut entries = Vec::with_capacity(scene.count::<MeshRenderer>());
        // Both go by object id.
        let mut same = true;
        for (id, m) in scene.iter::<MeshRenderer>() {
            while old.next_if(|e| e.id < id).is_some() {
                same = false;
            }
            if let Some(e) = old.next_if(|e| e.id == id) {
                if !all && e.renderer == *m && !e.chain.iter().any(touched) {
                    entries.push(e);
                    continue;
                }
                same = false;
            }
            // Another seat's viewmodel, or your own body seen from inside.
            let look = crate::seat::look(scene, id);
            if look == crate::seat::Look::Hide {
                continue;
            }
            same = false;
            reign::profile::count("mesh list entries made", 1.0);
            let mut entry = self.resident_entry(r, scene, db, id, m);
            entry.flags.shadow_only = look == crate::seat::Look::Shadow;
            entries.push(entry);
        }
        same &= old.next().is_none();
        self.resident.entries = entries;
        if !same {
            reign::profile::count("mesh list rebuilds", 1.0);
            self.resident.settle(&self.material_winds);
        }
    }

    /// Works out what it takes to draw `id`'s renderer `m`.
    fn resident_entry(
        &mut self,
        r: &mut Renderer,
        scene: &Scene,
        db: &AssetDb,
        id: ObjectId,
        m: &MeshRenderer,
    ) -> ResidentEntry {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (m.mesh.guid, m.shape, m.material.guid, &m.materials).hash(&mut h);
        let mut chain = Vec::new();
        let owner = crate::wind::sway_owner(scene, id);
        let mut owner_at = 0;
        let mut at = Some(id);
        while let Some(o) = at {
            if owner.is_some_and(|(w, _)| w == o) {
                owner_at = chain.len();
            }
            chain.push(o.index);
            at = scene.parent(o);
        }
        let mesh = self.mesh_of(r, db, m);
        let asset = if m.mesh.is_none() { None } else { db.load(m.mesh).ok() };
        let rigged = asset.as_ref().is_some_and(|a| a.skeleton.is_some());
        let own: Vec<Option<usize>> = asset
            .as_ref()
            .map(|a| a.submeshes.iter().map(|s| s.material_index).collect())
            .unwrap_or_default();
        let parts: Vec<(usize, MaterialId)> = if rigged {
            Vec::new()
        } else {
            (0..r.submesh_count(mesh))
                .map(|submesh| (submesh, self.part_material(r, db, m, &own, submesh)))
                .collect()
        };
        let model = Resident::world(&self.resident.locals, &chain);
        let lod = match scene.get::<scene3d::LodGroup>(id) {
            Some(group) if !rigged => {
                let mut levels = Vec::with_capacity(group.levels.len());
                for level in &group.levels {
                    let min_share = f32::from(level.screen_percent) / 100.0;
                    if !level.mesh.is_none() {
                        // A model of its own, with its own parts.
                        let own_m = MeshRenderer { mesh: level.mesh, ..m.clone() };
                        let lm = self.mesh_of(r, db, &own_m);
                        let lown: Vec<Option<usize>> = db
                            .load(level.mesh)
                            .map(|a| a.submeshes.iter().map(|s| s.material_index).collect())
                            .unwrap_or_default();
                        let lparts = (0..r.submesh_count(lm))
                            .map(|sub| (sub, self.part_material(r, db, &own_m, &lown, sub)))
                            .collect();
                        levels.push(LodPick { min_share, mesh: lm, parts: lparts, waiting: None });
                        continue;
                    }
                    let (lm, waiting) = self.lod_mesh(r, db, m, mesh, level);
                    levels.push(LodPick { min_share, mesh: lm, parts: parts.clone(), waiting });
                }
                let local = r.mesh_bounds(mesh).unwrap_or((Vec3::ZERO, f32::INFINITY));
                let world = EntryLod::place(local, &model);
                Some(Box::new(EntryLod { levels, local, world }))
            }
            _ => None,
        };
        // A plant if it has a WindSway, or any part's material sways.
        let material_wind = parts
            .iter()
            .chain(lod.iter().flat_map(|l| l.levels.iter().flat_map(|level| &level.parts)))
            .any(|(_, mat)| self.material_winds.contains_key(mat));
        let plant = (owner.is_some() || material_wind).then(|| {
            let owner = owner.map(|(o, w)| (o, owner_at, crate::wind::SwaySettings::of(w)));
            let bounds = r.mesh_bounds(mesh).unwrap_or((Vec3::ZERO, 1.0));
            let mut plant =
                Plant { owner, pivot: Vec3::ZERO, reach: 0.0, own_reach: 0.0, bounds, scale: 1.0 };
            plant.place(&self.resident.locals, &chain, &model);
            plant.reach = plant.own_reach;
            Box::new(plant)
        });
        ResidentEntry {
            plant,
            id,
            renderer: m.clone(),
            z: scene.transform(id).map_or(0, |t| t.z),
            batch: h.finish(),
            model,
            chain,
            parts,
            mesh,
            lod,
            tint: scene3d::color(m.color),
            flags: reign::render::MeshFlags {
                cast_shadows: m.cast_shadows,
                receive_shadows: m.receive_shadows,
                ..Default::default()
            },
        }
    }

    /// The material a renderer's `submesh` is drawn with: its own for that
    /// part, then one for the whole renderer, then the model's own, then
    /// plain white.
    fn part_material(
        &mut self,
        r: &mut Renderer,
        db: &AssetDb,
        m: &MeshRenderer,
        own: &[Option<usize>],
        submesh: usize,
    ) -> MaterialId {
        let chosen = m.materials.get(submesh).copied().filter(|h| !h.is_none());
        match (chosen, own.get(submesh).copied().flatten()) {
            (Some(h), _) => self.material_of(r, db, h),
            (None, _) if !m.material.is_none() => self.material_of(r, db, m.material),
            (None, Some(index)) => {
                self.model_material(r, db, m.mesh, index).unwrap_or_else(|| r.default_material())
            }
            (None, None) => r.default_material(),
        }
    }

    /// Particle effects start afresh: for Play and Stop.
    /// Runs the scene's 3D particle effects `seconds` on, a 60th at a time,
    /// as if that long had been drawn: for a single frame drawn without a
    /// window (`--screenshot`), which otherwise shows them just starting.
    pub fn prewarm_particles(&mut self, scene: &Scene, db: &AssetDb, seconds: f32) {
        let steps = (seconds.clamp(0.0, 10.0) * 60.0).round() as u32;
        let wind = reign::render::Wind { zones: crate::wind::sources(scene), ..Default::default() };
        for step in 0..steps {
            let time = step as f32 / 60.0;
            self.particles3d.sync(scene, 1.0 / 60.0, &wind, time, |h| load_effect(db, h));
        }
        // The wind blows as it would that far in, the same every time.
        self.wind_time = Some(seconds.max(0.0));
        // The frame drawn next carries on from here, not from a stale clock.
        self.particles3d.frame_time();
    }

    /// Recording frames off-line: effects step `step` seconds a frame, and
    /// the wind blows as it would `seconds` into the game, whatever the
    /// real clock says.
    pub fn record_clock(&mut self, seconds: f32, step: f32) {
        self.wind_time = Some(seconds.max(0.0));
        self.particles3d.fixed_step = Some(step);
    }

    pub fn reset_particles(&mut self) {
        self.particles.reset();
        self.particles3d.reset();
        self.trails.clear();
    }

    /// Notes which scene is being drawn ([`crate::World::scenes_entered`]):
    /// a new one starts its particle effects afresh.
    pub fn note_scene(&mut self, entered: u32) {
        if self.scene != Some(entered) {
            self.scene = Some(entered);
            self.particles.reset();
            self.particles3d.reset();
            self.trails.clear();
        }
    }

    /// Gives the sheet's texture its material, or takes it away, when the
    /// sheet's maps (or the texture) have changed since it was last done.
    fn sync_material(
        &mut self,
        r: &mut Renderer,
        db: &AssetDb,
        sheet: &SpriteSheet,
        tex: TextureId,
    ) {
        let key = material_key(db, sheet);
        if self.materials.get(&sheet.texture.guid) == Some(&key) {
            return;
        }
        self.materials.insert(sheet.texture.guid, key);
        match sheet_material(db, sheet) {
            Some(m) => r.set_material(tex, &m.rgba, m.width, m.height),
            None => r.clear_material(tex),
        }
    }

    /// Queues the scene's lights, and sets how bright it is where none reach:
    /// from its [`AmbientLight`], or fully lit without one.
    fn draw_lights(&self, r: &mut Renderer, scene: &Scene) {
        let mut lighting = match scene.iter::<AmbientLight>().next() {
            Some((_, a)) => Lighting {
                ambient: Color::rgba8(a.color.r, a.color.g, a.color.b, 255),
                ambient_intensity: a.intensity.to_f32(),
                ..Lighting::default()
            },
            None => Lighting::default(),
        };
        if let Some((_, post)) = scene.iter::<scene3d::PostProcess>().next() {
            post.grade(&mut lighting);
        }
        r.set_lighting(lighting);
        // Every frame, so taking the PostProcess away turns its effects off.
        r.set_camera_effects(scene3d::camera_effects(scene).unwrap_or_default());
        for (id, l) in scene.iter::<Light2D>().filter(|(_, l)| l.on) {
            let at = scene.world_position(id);
            r.light(Light {
                x: at.x.to_f32(),
                y: at.y.to_f32(),
                radius: l.radius.to_f32(),
                color: Color::rgba8(l.color.r, l.color.g, l.color.b, 255),
                intensity: l.intensity.to_f32(),
                height: l.height.to_f32(),
            });
        }
    }

    fn texture(
        &mut self,
        r: &mut Renderer,
        db: &AssetDb,
        handle: Handle<Texture>,
    ) -> Option<(TextureId, u8)> {
        let guid = handle.guid;
        let version = db.version(guid);
        let loaded = match db.load(handle) {
            Ok(t) => t,
            Err(e) => {
                log::warn!("texture {guid}: {e}");
                return None;
            }
        };
        let img = &loaded.image;
        let id = match self.textures.get(&guid) {
            Some(&(v, id)) if v == version => id,
            Some(&(_, id)) => {
                r.replace_texture(id, &img.rgba, img.width, img.height);
                self.textures.insert(guid, (version, id));
                id
            }
            None => {
                let id = r.load_texture(&img.rgba, img.width, img.height);
                self.textures.insert(guid, (version, id));
                id
            }
        };
        Some((id, loaded.density.max(1)))
    }

    /// Queues a tilemap's visible layers, first layer at the back: only
    /// the cells inside `view` (x, y, w, h in world pixels).
    fn draw_tilemap(
        &mut self,
        r: &mut Renderer,
        db: &AssetDb,
        tm: &TilemapRenderer,
        (x, y): (i32, i32),
        view: [f32; 4],
    ) {
        let Ok(map) = db.load(tm.tilemap) else { return };
        let Ok(tileset) = db.load(map.tileset) else { return };
        let Some((tex, _)) = self.texture(r, db, tileset.texture) else { return };
        let per = tileset.tile_size.max(1);
        let columns = tileset.columns.max(1);
        let tile = TILE as f32;
        // The cells in view, clamped to the map below.
        let first = |v: f32, o: i32| (((v - o as f32) / tile).floor() as i64).max(0) as usize;
        let last = |v: f32, o: i32| ((v - o as f32) / tile).ceil().max(0.0) as usize;
        let (tx0, ty0) = (first(view[0], x), first(view[1], y));
        let (tx1, ty1) = (last(view[0] + view[2], x), last(view[1] + view[3], y));
        let c = tm.color;
        let tint = Color::rgba8(c.r, c.g, c.b, c.a);
        for layer in map.layers.iter().filter(|l| l.visible) {
            for ty in ty0..ty1.min(layer.rows.len()) {
                for tx in tx0..tx1 {
                    let Some(t) = layer.get(tx, ty) else { continue };
                    if tileset.count > 0 && t >= tileset.count {
                        continue;
                    }
                    let src =
                        [(t % columns) * per, (t / columns) * per, per, per].map(|v| v as f32);
                    let (wx, wy) = (x + tx as i32 * TILE, y + ty as i32 * TILE);
                    r.sprite(tex, src, wx as f32, wy as f32, tile, tile, false, tint);
                }
            }
        }
    }

    /// Queues a [`Text`], one glyph at a time, from `(x, y)`: the top of its
    /// first line, at the side its alignment says.
    /// Draws `text` at `(x, y)`, `size` times its own scale.
    fn draw_text(
        &mut self,
        r: &mut Renderer,
        db: &AssetDb,
        text: &Text,
        (x, y): (f32, f32),
        size: f32,
        look: Look,
    ) {
        let Ok(font) = db.load(text.font) else { return };
        let Some((tex, _)) = self.texture(r, db, font.texture) else { return };
        let scale = f32::from(text.scale.max(1)) * size;
        let (w, h) = (font.cell[0] as f32 * scale, font.cell[1] as f32 * scale);
        let tint = |c: Rgba8| Color::rgba8(c.r, c.g, c.b, c.a);
        // The effect's copies first, a font pixel away, then the text over
        // them.
        let copies = text.effect.offsets().iter().map(|&(dx, dy)| (dx, dy, text.effect_color));
        for (dx, dy, color) in copies.chain([(0, 0, text.color)]) {
            let (ox, oy) = (dx as f32 * scale, dy as f32 * scale);
            for (row, line) in text.text.split('\n').enumerate() {
                let width = line.chars().count() as i32 * w as i32;
                let left = x + ox - text.align_offset(width) as f32;
                for (column, ch) in line.chars().enumerate() {
                    let Some(src) = glyph_rect(&font, ch) else { continue };
                    if ch == ' ' {
                        continue;
                    }
                    let (gx, gy) = (left + column as f32 * w, y + oy + row as f32 * h);
                    r.sprite(tex, src.map(|v| v as f32), gx, gy, w, h, false, tint(color));
                    look.turn(r, (x, y));
                }
            }
        }
    }

    /// The renderer's mesh for a built-in shape.
    fn shape(&mut self, r: &mut Renderer, shape: Shape) -> MeshId {
        *self.shapes.entry(shape).or_insert_with(|| r.load_mesh(&shape.mesh()))
    }

    /// What a [`MeshRenderer`] draws: its mesh asset, uploaded (again when
    /// it changes), or its shape.
    fn mesh_of(&mut self, r: &mut Renderer, db: &AssetDb, m: &MeshRenderer) -> MeshId {
        if m.mesh.is_none() {
            return self.shape(r, m.shape);
        }
        let guid = m.mesh.guid;
        let version = db.version(guid);
        if let Some(&(v, id)) = self.meshes.get(&guid)
            && v == version
        {
            return id;
        }
        let data = match db.load(m.mesh) {
            Ok(mesh) => scene3d::mesh_data(&mesh),
            Err(e) => {
                log::warn!("mesh {guid}: {e}");
                return self.shape(r, m.shape);
            }
        };
        let id = match self.meshes.get(&guid) {
            Some(&(_, id)) => {
                r.replace_mesh(id, &data);
                id
            }
            None => r.load_mesh(&data),
        };
        self.meshes.insert(guid, (version, id));
        id
    }

    /// An object's 3D particles, each a quad facing `camera`, queued
    /// together as an instanced batch.
    fn draw_particles3d(
        &mut self,
        r: &mut Renderer,
        db: &AssetDb,
        scene: &Scene,
        id: ObjectId,
        camera: &reign::render::Camera3D,
    ) {
        let Some(ps) = scene.get::<crate::particles3d::ParticleSystem3D>(id) else { return };
        let Some((_, _, emitter)) = self.particles3d.emitters.get(&id) else { return };
        let (additive, glow) = (emitter.additive(), emitter.glow());
        if emitter.particles.is_empty() {
            return;
        }
        let quad = *self.particle_quad.get_or_insert_with(|| r.load_mesh(&particle_quad()));
        let key = (ps.texture.guid, additive, glow);
        let texture = if ps.texture.is_none() {
            glow.then(|| {
                *self.glow.get_or_insert_with(|| {
                    let (rgba, side) = glow_image();
                    r.load_texture(&rgba, side, side)
                })
            })
        } else {
            self.texture(r, db, ps.texture).map(|(t, _)| t)
        };
        let material = *self.particle_materials.entry(key).or_insert_with(|| {
            r.create_material(&reign::render::MeshMaterial {
                shader: reign::render::MeshShader::Unlit,
                base_map: texture,
                double_sided: true,
                transparent: !additive,
                additive,
                ..Default::default()
            })
        });
        let flags = reign::render::MeshFlags {
            cast_shadows: false,
            receive_shadows: false,
            ..Default::default()
        };
        let Some((_, _, emitter)) = self.particles3d.emitters.get(&id) else { return };
        for p in &emitter.particles {
            let (c, size) = emitter.look(p);
            let model = crate::particles3d::billboard(camera, p.position, size);
            let tint = Color { r: c[0], g: c[1], b: c[2], a: c[3] };
            r.draw_submesh_skinned(quad, 0, material, &model, tint, flags, &[]);
        }
    }

    /// Spray where floating bodies have splashed into the water since the
    /// last frame, and the bursts still flying.
    fn draw_splashes(&mut self, r: &mut Renderer, scene: &Scene, camera: &reign::render::Camera3D) {
        let now = std::time::Instant::now();
        let dt = self.splash_clock.map_or(0.0, |l| now.duration_since(l).as_secs_f32()).min(0.1);
        self.splash_clock = Some(now);
        let mut seen = HashMap::new();
        for (id, b) in scene.iter::<crate::ocean::Buoyancy3D>() {
            seen.insert(id, b.splashes);
            if self.splash_seen.get(&id).is_some_and(|&was| was != b.splashes) {
                let model = scene3d::world_matrix(scene, id);
                let at = model.transform_point(Vec3::ZERO);
                let across = [Vec3::X, Vec3::Z]
                    .map(|a| model.transform_vector(a).length())
                    .into_iter()
                    .fold(0.0, f32::max);
                let effect = std::sync::Arc::new(crate::ocean::splash_effect(across * 0.5));
                let seed = u64::from(id.index) << 32 | u64::from(b.splashes);
                let frame = reign::render::Mat4::translation(at);
                self.splashes.push((frame, crate::particles3d::Emitter::new(effect, seed)));
            }
        }
        self.splash_seen = seen;
        // Puffs of spray off the bows of fast ones.
        for (at, size, seed) in self.wakes.spray(scene) {
            let effect = std::sync::Arc::new(crate::ocean::bow_spray_effect(size));
            let frame = reign::render::Mat4::translation(at);
            self.splashes.push((frame, crate::particles3d::Emitter::new(effect, seed)));
        }
        for (frame, e) in &mut self.splashes {
            e.step_in_wind(dt, frame, 32.0, |_| Vec3::ZERO);
        }
        self.splashes.retain(|(_, e)| !e.finished());
        if self.splashes.is_empty() {
            return;
        }
        let quad = *self.particle_quad.get_or_insert_with(|| r.load_mesh(&particle_quad()));
        let texture = *self.glow.get_or_insert_with(|| {
            let (rgba, side) = glow_image();
            r.load_texture(&rgba, side, side)
        });
        let material =
            *self.particle_materials.entry((Guid(0), false, true)).or_insert_with(|| {
                r.create_material(&reign::render::MeshMaterial {
                    shader: reign::render::MeshShader::Unlit,
                    base_map: Some(texture),
                    double_sided: true,
                    transparent: true,
                    ..Default::default()
                })
            });
        let flags = reign::render::MeshFlags {
            cast_shadows: false,
            receive_shadows: false,
            ..Default::default()
        };
        for (_, e) in &self.splashes {
            for p in &e.particles {
                let (c, size) = e.look(p);
                let model = crate::particles3d::billboard(camera, p.position, size);
                let tint = Color { r: c[0], g: c[1], b: c[2], a: c[3] };
                r.draw_submesh_skinned(quad, 0, material, &model, tint, flags, &[]);
            }
        }
    }

    /// The ocean's spray ([`crate::ocean_spray`]), brought up to `seconds`
    /// on its clock: drops as soft billboards, impacts' foam as lacy
    /// patches lying on the water, tinted by the sun and sky.
    fn draw_spray(
        &mut self,
        r: &mut Renderer,
        sea: &crate::ocean_spray::Sea,
        seconds: f32,
        camera: &reign::render::Camera3D,
    ) {
        self.spray.update(sea, seconds);
        if self.spray.drops.is_empty() && self.spray.patches.is_empty() {
            return;
        }
        let quad = *self.particle_quad.get_or_insert_with(|| r.load_mesh(&particle_quad()));
        let glow = *self.glow.get_or_insert_with(|| {
            let (rgba, side) = glow_image();
            r.load_texture(&rgba, side, side)
        });
        let lace = *self.spray_patch.get_or_insert_with(|| {
            let (rgba, side) = crate::ocean_spray::patch_image();
            r.load_texture(&rgba, side, side)
        });
        let mut material = |texture: TextureId, key: Guid| {
            *self.particle_materials.entry((key, false, true)).or_insert_with(|| {
                r.create_material(&reign::render::MeshMaterial {
                    shader: reign::render::MeshShader::Unlit,
                    base_map: Some(texture),
                    double_sided: true,
                    transparent: true,
                    ..Default::default()
                })
            })
        };
        let drop_material = material(glow, Guid(0));
        // A key no asset has.
        let patch_material = material(lace, Guid(u128::MAX));
        let flags = reign::render::MeshFlags {
            cast_shadows: false,
            receive_shadows: false,
            ..Default::default()
        };
        let patches = self.spray.patches.len();
        let t = self.spray_tint.unwrap_or(Color::WHITE);
        for (i, (model, alpha)) in
            crate::ocean_spray::quads(&self.spray, camera, sea).into_iter().enumerate()
        {
            let m = if i < patches { patch_material } else { drop_material };
            let tint = Color { r: t.r, g: t.g, b: t.b, a: alpha.clamp(0.0, 1.0) };
            r.draw_submesh_skinned(quad, 0, m, &model, tint, flags, &[]);
        }
    }

    /// An object's [`crate::foliage::Foliage`]: its copies, placed again only
    /// when it or its object changes, those within its draw distance of
    /// `camera` queued together as instanced batches.
    fn draw_foliage(
        &mut self,
        r: &mut Renderer,
        db: &AssetDb,
        scene: &Scene,
        id: ObjectId,
        f: &crate::foliage::Foliage,
        camera: &reign::render::Camera3D,
    ) {
        let centre = scene3d::world_matrix(scene, id).transform_point(Vec3::ZERO);
        let current = self
            .foliage
            .get_mut(&id)
            .is_some_and(|placed| placed.refresh(f, scene, centre, &self.ground));
        if !current {
            let placed = crate::foliage::Placed::new(f, scene, centre, &self.ground);
            self.foliage.insert(id, placed);
        }
        let far = f.draw_distance.to_f32();
        let far = if far > 0.0 { far } else { f32::INFINITY };
        let Some(&crate::foliage::Placed { around: (middle, radius), largest, .. }) =
            self.foliage.get(&id)
        else {
            return;
        };
        // All of it too far away (with room for rounding)?
        if (middle - camera.eye).length() - radius > far * 1.001 {
            return;
        }
        let renderer = MeshRenderer { mesh: f.mesh, shape: f.shape, ..MeshRenderer::default() };
        let mesh = self.mesh_of(r, db, &renderer);
        let material = self.material_of(r, db, f.material);
        // Copies sway like plants about their roots with a WindSway on the
        // object or a material with wind; else they bend like grass.
        let plant = scene
            .get::<crate::WindSway>(id)
            .map(crate::wind::SwaySettings::of)
            .or(self.material_winds.get(&material).copied())
            .filter(crate::wind::SwaySettings::moves);
        let bounds = r.mesh_bounds(mesh).unwrap_or((Vec3::ZERO, 1.0));
        let flags = reign::render::MeshFlags {
            cast_shadows: f.cast_shadows,
            receive_shadows: f.receive_shadows,
            wind: if plant.is_some() { 0 } else { f.wind.min(100) },
            bends: f.interactive || plant.is_some_and(|p| p.interactive),
            shadow_only: false,
            sway: None,
        };
        // All of it out of view? A copy reaches as far as its mesh, and
        // further when it sways.
        let size = (bounds.0.length() + bounds.1) * largest;
        let sway = plant.as_ref().map_or(0.0, |p| {
            let s = p.at(Vec3::ZERO, size.max(p.height * largest));
            s.height * 0.25 * (1.0 + s.bend)
        });
        if !f.cast_shadows && !r.may_see(middle, radius + size + sway) {
            return;
        }
        let far = far * far;
        let base = scene3d::color(f.color);
        let Some(crate::foliage::Placed { copies, .. }) = self.foliage.get(&id) else { return };
        for c in copies {
            let d = c.at - camera.eye;
            if d.x * d.x + d.y * d.y + d.z * d.z > far {
                continue;
            }
            let tint =
                Color { r: base.r * c.shade, g: base.g * c.shade, b: base.b * c.shade, a: base.a };
            let mut flags = flags;
            if let Some(p) = &plant {
                let height = if p.height > 0.0 {
                    p.height * c.model.transform_vector(Vec3::Y).length()
                } else {
                    crate::wind::reach_above(&c.model, bounds, c.at)
                };
                flags.sway = Some(p.at(c.at, height));
            }
            r.draw_submesh_skinned(mesh, 0, material, &c.model, tint, flags, &[]);
        }
    }

    /// The scene's wind zones and, if any foliage parts, the nearest
    /// benders (with their trails) seen from `eye`, on the wind's clock.
    fn wind(&mut self, scene: &Scene, eye: Vec3) -> reign::render::Wind {
        let time = self.wind_time.unwrap_or_else(reign::render::wind_seconds);
        // Interactive grass and reactive fog part round them.
        let parts = scene.iter::<crate::foliage::Foliage>().any(|(_, f)| f.interactive)
            || self.resident.interactive
            || crate::fog3d::stirred(scene);
        let benders = if parts {
            self.trails.update(&crate::wind::benders(scene), time, eye)
        } else {
            Vec::new()
        };
        reign::render::Wind { zones: crate::wind::sources(scene), benders, time: Some(time) }
    }

    /// An object's [`crate::Terrain3D`]: its mesh, made again only when the
    /// terrain or its heightmap changes, at the object's position and scale.
    fn draw_terrain(
        &mut self,
        r: &mut Renderer,
        db: &AssetDb,
        scene: &Scene,
        id: ObjectId,
        t: &crate::terrain::Terrain3D,
    ) {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let version = if t.heightmap.is_none() { 0 } else { db.version(t.heightmap.guid) };
        (t, version).hash(&mut h);
        let key = h.finish();
        let mesh = match self.terrains.get(&id) {
            Some(&(k, mesh)) if k == key => mesh,
            found => {
                let data = crate::terrain::mesh(t, &crate::terrain::grid(t, Some(db)));
                let mesh = match found {
                    Some(&(_, mesh)) => {
                        r.replace_mesh(mesh, &data);
                        mesh
                    }
                    None => r.load_mesh(&data),
                };
                self.terrains.insert(id, (key, mesh));
                mesh
            }
        };
        let frame = crate::physics3d::frame(scene, id);
        let [x, y, z] = frame.origin.to_f32();
        let [sx, sy, sz] = frame.scale.to_f32();
        let model = reign::render::Mat4::translation(Vec3::new(x, y, z))
            * reign::render::Mat4::scale(Vec3::new(sx, sy, sz));
        let material = self.material_of(r, db, t.material);
        let flags = reign::render::MeshFlags {
            cast_shadows: t.cast_shadows,
            receive_shadows: t.receive_shadows,
            ..Default::default()
        };
        let white = scene3d::color(Rgba8::WHITE);
        r.draw_submesh_skinned(mesh, 0, material, &model, white, flags, &[]);
    }

    /// The mesh a [`scene3d::LodGroup`] level draws in place of `base` (the
    /// renderer's own): its own model, or a simplified copy made on a
    /// worker thread, again when the model changes. While the copy is being
    /// made it's `base`, with the copy's key to look for later.
    fn lod_mesh(
        &mut self,
        r: &mut Renderer,
        db: &AssetDb,
        m: &MeshRenderer,
        base: MeshId,
        level: &scene3d::LodLevel,
    ) -> (MeshId, Option<crate::lod::LodKey>) {
        if !level.mesh.is_none() {
            let own = MeshRenderer { mesh: level.mesh, ..m.clone() };
            return (self.mesh_of(r, db, &own), None);
        }
        if level.detail >= 100 {
            return (base, None);
        }
        let key = (m.mesh.guid, m.shape, level.detail.max(1));
        let version = if m.mesh.is_none() { 0 } else { db.version(m.mesh.guid) };
        if let Some(&(v, id)) = self.lods.get(&key)
            && v == version
        {
            return (id.unwrap_or(base), None);
        }
        let builder = self.lod_builder.get_or_insert_with(crate::lod::LodBuilder::default);
        builder.request(key, version, || {
            if m.mesh.is_none() {
                Some(m.shape.mesh())
            } else {
                db.load(m.mesh).ok().map(|mesh| scene3d::mesh_data(&mesh))
            }
        });
        (base, Some(key))
    }

    /// Takes in the simplified meshes finished since the last frame (with
    /// `wait`, all of them: for a frame drawn once, without a window), and
    /// points the resident objects waiting for them at them. True if any
    /// arrived.
    pub fn take_lods(&mut self, r: &mut Renderer, wait: bool) -> bool {
        let Some(builder) = self.lod_builder.as_mut() else { return false };
        if !wait && !builder.busy() {
            return false;
        }
        let built = builder.finished(wait);
        if built.is_empty() {
            return false;
        }
        for b in built {
            let old = self.lods.get(&b.key).and_then(|&(_, id)| id);
            let id = match (b.mesh, old) {
                (Some(data), Some(id)) => {
                    r.replace_mesh(id, &data);
                    Some(id)
                }
                (Some(data), None) => Some(r.load_mesh(&data)),
                (None, _) => None,
            };
            // Shadows count a switch of level as the same caster.
            let full = if b.key.0 == Guid::NIL {
                Some(self.shape(r, b.key.1))
            } else {
                self.meshes.get(&b.key.0).map(|&(_, full)| full)
            };
            if let (Some(lod), Some(full)) = (id, full) {
                r.set_lod_of(lod, full);
            }
            self.lods.insert(b.key, (b.version, id));
        }
        for e in &mut self.resident.entries {
            let Some(lod) = &mut e.lod else { continue };
            for level in &mut lod.levels {
                if let Some(key) = level.waiting
                    && let Some(&(_, id)) = self.lods.get(&key)
                {
                    level.mesh = id.unwrap_or(e.mesh);
                    level.waiting = None;
                }
            }
        }
        true
    }

    /// Whether levels of detail are still being made.
    pub fn lods_pending(&self) -> bool {
        self.lod_builder.as_ref().is_some_and(crate::lod::LodBuilder::busy)
    }

    /// Material `index` of the model `mesh` (its glTF or `.mtl` materials),
    /// made for the renderer with its textures, again when the model or its
    /// textures change.
    fn model_material(
        &mut self,
        r: &mut Renderer,
        db: &AssetDb,
        mesh: Handle<reign::assets::Mesh>,
        index: usize,
    ) -> Option<MaterialId> {
        let asset = db.load(mesh).ok()?;
        let material = asset.materials.get(index)?;
        let images = asset.material_images.get(index).copied().unwrap_or_default();
        let version = db.version(mesh.guid);
        let mut embedded = |r: &mut Renderer, image: Option<usize>, data: bool| {
            let i = image?;
            let img = asset.images.get(i)?;
            let key = (mesh.guid, i, data);
            let id = match self.model_images.get(&key) {
                Some(&(v, id)) if v == version => id,
                Some(&(_, id)) => {
                    r.replace_texture(id, &img.rgba, img.width, img.height);
                    id
                }
                None if data => r.load_data_texture(&img.rgba, img.width, img.height),
                None => r.load_texture(&img.rgba, img.width, img.height),
            };
            self.model_images.insert(key, (version, id));
            Some(id)
        };
        let embedded_maps = scene3d::MaterialMaps {
            base: embedded(r, images.base_map, false),
            normal: embedded(r, images.normal_map, true),
            metallic: embedded(r, images.metallic_map, true),
            occlusion: embedded(r, images.occlusion_map, true),
            emission: embedded(r, images.emission_map, false),
        };
        // A map is an asset beside the model, or an image inside it.
        let from_assets = self.maps(r, db, material);
        let maps = scene3d::MaterialMaps {
            base: from_assets.base.or(embedded_maps.base),
            normal: from_assets.normal.or(embedded_maps.normal),
            metallic: from_assets.metallic.or(embedded_maps.metallic),
            occlusion: from_assets.occlusion.or(embedded_maps.occlusion),
            emission: from_assets.emission.or(embedded_maps.emission),
        };
        let key = (version, maps);
        match self.model_materials.get(&(mesh.guid, index)) {
            Some(&(k, id)) if k == key => Some(id),
            found => {
                let made = scene3d::mesh_material(material, maps);
                let id = match found {
                    Some(&(_, id)) => {
                        r.update_material(id, &made);
                        id
                    }
                    None => r.create_material(&made),
                };
                self.model_materials.insert((mesh.guid, index), (key, id));
                Some(id)
            }
        }
    }

    /// A material asset's texture assets in the renderer: base and emission
    /// as colour, normal, metallic and occlusion as data.
    fn maps(
        &mut self,
        r: &mut Renderer,
        db: &AssetDb,
        m: &reign::assets::Material,
    ) -> scene3d::MaterialMaps {
        scene3d::MaterialMaps {
            base: self.material_texture(r, db, m.base_map, true),
            normal: self.material_texture(r, db, m.normal_map, false),
            metallic: self.material_texture(r, db, m.metallic_map, false),
            occlusion: self.material_texture(r, db, m.occlusion_map, false),
            emission: self.material_texture(r, db, m.emission_map, true),
        }
    }

    /// A material's texture in the renderer: BC7-compressed where the GPU
    /// reads that and the texture allows it, else as it is. `srgb` for
    /// colour (base, emission), else data.
    fn material_texture(
        &mut self,
        r: &mut Renderer,
        db: &AssetDb,
        handle: Handle<Texture>,
        srgb: bool,
    ) -> Option<TextureId> {
        if handle.is_none() {
            return None;
        }
        let plain = |view: &mut Self, r: &mut Renderer| {
            if srgb {
                view.texture(r, db, handle).map(|(t, _)| t)
            } else {
                view.data_texture(r, db, handle)
            }
        };
        if !r.supports_bc7() || !crate::texture_cache::wants_compression(db, handle.guid) {
            return plain(self, r);
        }
        let key = (handle.guid, srgb);
        let version = db.version(handle.guid);
        let had = match self.bc7_textures.get(&key) {
            Some(&(v, Some(id))) if v == version => return Some(id),
            Some(&(v, None)) if v == version => return plain(self, r),
            Some(&(_, id)) => id,
            None => None,
        };
        let Some(image) = crate::texture_cache::get(db, handle, srgb) else {
            self.bc7_textures.insert(key, (version, None));
            return plain(self, r);
        };
        let (w, h, levels) = (image.width, image.height, &image.levels);
        let id = match had {
            Some(id) if r.replace_bc7_texture(id, w, h, srgb, levels) => Some(id),
            _ => r.load_bc7_texture(w, h, srgb, levels),
        };
        self.bc7_textures.insert(key, (version, id));
        match id {
            Some(id) => Some(id),
            None => plain(self, r),
        }
    }

    /// Queues a [`crate::Decal3D`]: with its material, or one made from
    /// its texture (or the built-in splat) alone.
    fn draw_decal(
        &mut self,
        r: &mut Renderer,
        db: &AssetDb,
        scene: &Scene,
        id: ObjectId,
        d: &crate::Decal3D,
    ) {
        let material = if d.material.is_none() {
            let texture = if d.texture.is_none() {
                match self.splat {
                    Some(t) => Some(t),
                    None => {
                        let (rgba, side) = crate::decal::splat_image();
                        let t = r.load_texture(&rgba, side, side);
                        self.splat = Some(t);
                        Some(t)
                    }
                }
            } else {
                self.texture(r, db, d.texture).map(|(t, _)| t)
            };
            let Some(texture) = texture else { return };
            match self.decal_materials.iter().find(|(t, _)| *t == texture) {
                Some(&(_, m)) => m,
                None => {
                    let m = r.create_material(&reign::render::MeshMaterial {
                        base_map: Some(texture),
                        smoothness: 0.2,
                        ..Default::default()
                    });
                    self.decal_materials.push((texture, m));
                    m
                }
            }
        } else {
            self.material_of(r, db, d.material)
        };
        let decal = crate::decal::render_decal(scene, id, d);
        r.decal3d(&reign::render::Decal { material, ..decal });
    }

    /// A texture uploaded as data rather than colour: a normal map.
    fn data_texture(
        &mut self,
        r: &mut Renderer,
        db: &AssetDb,
        handle: Handle<Texture>,
    ) -> Option<TextureId> {
        if handle.is_none() {
            return None;
        }
        let guid = handle.guid;
        let version = db.version(guid);
        let loaded = match db.load(handle) {
            Ok(t) => t,
            Err(e) => {
                log::warn!("texture {guid}: {e}");
                return None;
            }
        };
        let img = &loaded.image;
        let id = match self.data_textures.get(&guid) {
            Some(&(v, id)) if v == version => id,
            Some(&(_, id)) => {
                r.replace_texture(id, &img.rgba, img.width, img.height);
                id
            }
            None => r.load_data_texture(&img.rgba, img.width, img.height),
        };
        self.data_textures.insert(guid, (version, id));
        Some(id)
    }

    /// A material asset for the renderer, made (again when it or its
    /// textures change), or the renderer's default for none.
    /// Loads every model, material and texture the scene's mesh
    /// renderers use, in parallel, before they're first drawn: a big scene
    /// otherwise decodes its textures one by one on the first frame. Only
    /// when the renderers or the assets have changed.
    fn preload(&mut self, r: &Renderer, scene: &Scene, db: &AssetDb) {
        let key = (scene.content_stamp::<MeshRenderer>(), db.generation());
        if self.preloaded == Some(key) {
            return;
        }
        self.preloaded = Some(key);
        let mut meshes = Vec::new();
        let mut materials = Vec::new();
        for (_, m) in scene.iter::<MeshRenderer>() {
            meshes.push(m.mesh);
            materials.push(m.material);
            materials.extend(m.materials.iter().copied());
        }
        let started = std::time::Instant::now();
        db.preload(meshes.iter().copied());
        db.preload(materials.iter().copied());
        // Each map, and whether it's colour.
        let mut textures: Vec<(Handle<Texture>, bool)> = Vec::new();
        let mut maps = |m: &reign::assets::Material| {
            textures.extend([(m.base_map, true), (m.emission_map, true)]);
            textures.extend([(m.normal_map, false), (m.metallic_map, false)]);
            textures.push((m.occlusion_map, false));
        };
        for h in materials.iter().filter(|h| !h.is_none()) {
            if let Ok(m) = db.load(*h) {
                maps(&m);
            }
        }
        meshes.sort_by_key(|h| h.guid);
        meshes.dedup_by_key(|h| h.guid);
        for h in meshes.iter().filter(|h| !h.is_none()) {
            if let Ok(mesh) = db.load(*h) {
                mesh.materials.iter().for_each(&mut maps);
            }
        }
        textures.retain(|(h, _)| !h.is_none());
        textures.sort_by_key(|(h, srgb)| (h.guid, *srgb));
        textures.dedup_by_key(|(h, srgb)| (h.guid, *srgb));
        // Compressed ones come from the cache (or are made); the rest load.
        let (compressed, plain): (Vec<_>, Vec<_>) = textures.into_iter().partition(|(h, _)| {
            r.supports_bc7() && crate::texture_cache::wants_compression(db, h.guid)
        });
        let compressed: Vec<_> = compressed
            .into_iter()
            .filter(|key| !self.bc7_textures.contains_key(&(key.0.guid, key.1)))
            .collect();
        let plain: Vec<Handle<Texture>> =
            plain.into_iter().map(|(h, _)| h).filter(|h| !db.is_cached(h.guid)).collect();
        let count = compressed.len() + plain.len();
        crate::texture_cache::prepare(db, &compressed);
        db.preload(plain);
        if count > 0 {
            log::info!("loaded {count} textures in {:.1?}", started.elapsed());
        }
    }

    fn material_of(
        &mut self,
        r: &mut Renderer,
        db: &AssetDb,
        handle: Handle<reign::assets::Material>,
    ) -> MaterialId {
        if handle.is_none() {
            return r.default_material();
        }
        let guid = handle.guid;
        let material = match db.load(handle) {
            Ok(material) => material,
            Err(e) => {
                log::warn!("material {guid}: {e}");
                return r.default_material();
            }
        };
        let maps = self.maps(r, db, &material);
        let key = (db.version(guid), maps);
        let id = self.material_asset(r, guid, &material, key);
        match material.wind {
            Some(w) => self.material_winds.insert(id, crate::wind::SwaySettings::of_material(&w)),
            None => self.material_winds.remove(&id),
        };
        id
    }

    /// The renderer's material for a material asset, made or brought up to
    /// date when `key` (its version and maps) changed.
    fn material_asset(
        &mut self,
        r: &mut Renderer,
        guid: Guid,
        material: &reign::assets::Material,
        key: MaterialKey3D,
    ) -> MaterialId {
        let maps = key.1;
        match self.materials3d.get(&guid) {
            Some(&(k, id)) if k == key => id,
            found => {
                let made = scene3d::mesh_material(material, maps);
                let id = match found {
                    Some(&(_, id)) => {
                        r.update_material(id, &made);
                        id
                    }
                    None => r.create_material(&made),
                };
                self.materials3d.insert(guid, (key, id));
                id
            }
        }
    }

    /// The Material tab's preview: `material` on a sphere (or a cube) one
    /// unit across, lit by a sun from `light_yaw` radians round it under a
    /// sky of `sky` (sky, horizon, ground), drawn and presented exactly as
    /// the game draws a mesh. The light, sky and camera are made as scene
    /// objects, so they're read the way the game reads them.
    pub fn draw_material_preview(
        &mut self,
        r: &mut Renderer,
        db: &AssetDb,
        material: &reign::assets::Material,
        cube: bool,
        light_yaw: f32,
        sky: [[u8; 3]; 3],
    ) {
        use reign::core::{Fx, FxVec3};
        let fx = |v: f32| Fx::from_raw((v * 256.0).round() as i32);
        let mut scene = Scene::new();
        let eye = scene.spawn("Preview Camera");
        let at = FxVec3::new(Fx::ZERO, Fx::ZERO, fx(if cube { 2.1 } else { 1.7 }));
        scene.insert(eye, scene3d::Transform3D { position: at, ..Default::default() });
        scene.insert(eye, scene3d::Camera3D { look_at: "Preview".into(), ..Default::default() });
        let sun = scene.spawn("Preview Sun");
        // Where the light comes from, as the CPU preview has it; the light
        // shines the other way.
        let to_light = [light_yaw.sin() * -0.8, 0.7, light_yaw.cos() * 0.8];
        let direction = FxVec3::new(fx(-to_light[0]), fx(-to_light[1]), fx(-to_light[2]));
        scene.insert(sun, scene3d::DirectionalLight { direction, ..Default::default() });
        let rgba = |c: [u8; 3]| Rgba8::rgb(c[0], c[1], c[2]);
        let environment = scene3d::Environment3D {
            sky: rgba(sky[0]),
            horizon: rgba(sky[1]),
            ground: rgba(sky[2]),
            ..Default::default()
        };
        scene.insert(sun, environment);
        let object = scene.spawn("Preview");
        scene.insert(object, scene3d::Transform3D::default());
        if cube {
            // Turned so three faces show.
            let turned = FxVec3::new(fx(25.0), fx(35.0), Fx::ZERO);
            scene.insert(object, scene3d::Transform3D { rotation: turned, ..Default::default() });
        }

        r.set_camera3d(&scene3d::scene_camera(&scene));
        r.set_sun(scene3d::scene_sun(&scene));
        r.set_environment(scene3d::scene_environment(&scene));
        // Behind it, as a scene with `draw_sky` has it.
        r.sky();
        let shape = if cube { Shape::Cube } else { Shape::Sphere };
        let mesh = self.shape(r, shape);
        let maps = self.maps(r, db, material);
        let made = scene3d::mesh_material(material, maps);
        let id = match self.preview_material {
            Some(id) => {
                r.update_material(id, &made);
                id
            }
            None => {
                let id = r.create_material(&made);
                self.preview_material = Some(id);
                id
            }
        };
        let model = scene3d::world_matrix(&scene, object);
        let flags = reign::render::MeshFlags::default();
        let white = scene3d::color(Rgba8::WHITE);
        r.draw_submesh_skinned(mesh, 0, id, &model, white, flags, &[]);
        r.present(Color::BLACK);
    }

    /// Moves every [`crate::Foliage2D`] strip on a frame: the bodies near
    /// it push it, triggers cut it, the wind sways it.
    fn step_foliage2d(&mut self, r: &mut Renderer, scene: &Scene, db: &AssetDb) {
        use crate::foliage2d::{Foliage2DState, blade_rects, wind_along};
        if !Foliage2DState::wanted(scene) {
            return;
        }
        let time = self.wind_time.unwrap_or_else(reign::render::wind_seconds);
        self.foliage2d.begin(scene, time);
        self.foliage2d.retain(scene);
        let wind = reign::render::Wind { zones: crate::wind::sources(scene), ..Default::default() };
        for (id, f) in scene.iter::<crate::Foliage2D>() {
            let blades = if f.sheet.is_none() {
                None
            } else {
                db.load(f.sheet).ok().and_then(|sheet| {
                    let (tex, _) = self.texture(r, db, sheet.texture)?;
                    Some((tex, blade_rects(&sheet, &f.sprite)))
                })
            };
            let p = scene.world_position(id);
            let at = (p.x.to_f32(), p.y.to_f32());
            let middle = wind_along(&wind, at.0, time);
            self.foliage2d.step(id, f, at, blades, middle);
        }
    }

    /// Queues every sprite, image, tilemap, text and mesh, back to front, then
    /// the particle effects over them. Meshes go with their object's `z`,
    /// before the 2D at the same `z`, so meshes at one `z` share a depth
    /// buffer. 3D is seen through `camera3d`, or the scene's own
    /// [`scene3d::Camera3D`] if `None`. `view` is
    /// the world rectangle on screen (x, y, w, h): tilemaps draw only the
    /// cells inside it.
    pub fn draw_objects(
        &mut self,
        r: &mut Renderer,
        scene: &Scene,
        db: &AssetDb,
        view: [f32; 4],
        camera3d: Option<reign::render::Camera3D>,
    ) {
        // (z, is 2D, batch, object), besides the resident meshes, which are
        // in order already: an object with both a mesh and 2D is in both. Meshes at one z share a depth buffer, so their order
        // there doesn't show: they go by mesh and material (`batch`), so
        // copies of one queue together and draw as one instanced call.
        let mut items: Vec<(i32, bool, u64, ObjectId)> = Vec::new();
        let z = |id| scene.transform(id).map_or(0, |t| t.z);
        self.preload(r, scene, db);
        self.refresh_resident(r, scene, db);
        self.take_lods(r, false);
        // Foliage is drawn with the meshes, keyed apart from a renderer on
        // the same object.
        let mut snaps = false;
        for (id, f) in scene.iter::<crate::foliage::Foliage>() {
            items.push((z(id), false, FOLIAGE, id));
            snaps |= f.snap_to_ground;
        }
        if snaps {
            self.ground.refresh(scene);
        }
        // What this machine's seat doesn't see (see crate::seat).
        let shown = |id: ObjectId| crate::seat::look(scene, id) != crate::seat::Look::Hide;
        for (id, _) in
            scene.iter::<crate::particles3d::ParticleSystem3D>().filter(|(id, _)| shown(*id))
        {
            items.push((z(id), false, PARTICLES_3D, id));
        }
        for (id, _) in scene.iter::<crate::terrain::Terrain3D>() {
            items.push((z(id), false, TERRAIN, id));
        }
        for (id, _) in scene.iter::<crate::ocean::Ocean3D>() {
            items.push((z(id), false, OCEAN, id));
        }
        // Decals go in the run of the meshes at their z, over them.
        for (id, _) in scene.iter::<crate::Decal3D>() {
            items.push((z(id), false, DECAL, id));
        }
        // Where 3D is seen from: also what levels of detail are chosen by.
        let seen_from = camera3d.unwrap_or_else(|| scene3d::scene_camera(scene));
        // The wind foliage sways in and particles are pushed by, and what
        // parts the grass.
        let wind = self.wind(scene, seen_from.eye);
        // 3D particles step once a frame, before any are drawn.
        if scene.iter::<crate::particles3d::ParticleSystem3D>().next().is_some() {
            let dt = self.particles3d.frame_time();
            let time = wind.time.unwrap_or(0.0);
            let _t = reign::profile::scope("draw: particles");
            self.particles3d.sync(scene, dt, &wind, time, |h| load_effect(db, h));
        }
        for (id, _) in scene.iter::<TilemapRenderer>().filter(|(id, _)| shown(*id)) {
            items.push((z(id), true, 0, id));
        }
        for (id, _) in scene.iter::<SpriteRenderer>().filter(|(id, _)| shown(*id)) {
            items.push((z(id), true, 0, id));
        }
        for (id, _) in scene.iter::<Image>().filter(|(id, _)| shown(*id)) {
            items.push((z(id), true, 0, id));
        }
        for (id, _) in scene.iter::<Text>().filter(|(id, _)| shown(*id)) {
            items.push((z(id), true, 0, id));
        }
        for (id, _) in scene.iter::<TrailRenderer>().filter(|(id, _)| shown(*id)) {
            items.push((z(id), true, 0, id));
        }
        // World canvases draw at their object's z, overlay ones after
        // everything (see `draw_ui`).
        for (id, c) in scene.iter::<crate::ui::Canvas>() {
            if c.render_mode == crate::ui::RenderMode::World {
                items.push((z(id), true, 0, id));
            }
        }
        let world_ui = scene
            .iter::<crate::ui::Canvas>()
            .any(|(_, c)| c.render_mode == crate::ui::RenderMode::World)
            .then(|| {
                crate::ui::layout::layout(
                    scene,
                    (reign::core::Fx::ONE, reign::core::Fx::ONE),
                    &crate::ui::layout::font_cells,
                )
            });
        for (id, f) in scene.iter::<crate::Foliage2D>() {
            items.push((z(id), true, 0, id));
            items.push((f.front_z, true, GRASS_FRONT, id));
        }
        self.step_foliage2d(r, scene, db);
        items.sort();
        items.dedup();
        let mut environment = scene3d::scene_environment(scene);
        // The panorama's texture, uploaded like any other.
        if let Some(env) = environment.as_mut()
            && let Some((_, e)) = scene.iter::<scene3d::Environment3D>().next()
            && !e.panorama.is_none()
        {
            env.panorama = self.texture(r, db, e.panorama).map(|(t, _)| t);
        }
        // The time of day's sun, sky and stars, and the clouds drifting on
        // the wind's clock.
        let mut sun = scene3d::scene_sun(scene);
        let seconds = wind.time.unwrap_or(0.0);
        let tint = crate::fog3d::DayTint::before(&mut environment);
        crate::daynight::apply(scene, &mut sun, &mut environment, seconds);
        tint.after(&mut environment);
        crate::clouds::apply(scene, &mut environment, &wind, seconds);
        let sky = scene.iter::<scene3d::Environment3D>().next().is_some_and(|(_, e)| e.draw_sky);
        let in_3d =
            sky || !self.resident.order.is_empty() || items.iter().any(|&(_, flat, _, _)| !flat);
        // Fog volumes and volumetric height fog, over the finished 3D world.
        r.set_volumetric_fog(if in_3d { crate::fog3d::volumetric(scene) } else { None });
        if in_3d {
            r.set_camera3d(&seen_from);
            r.set_wind(wind);
            let (antialiasing, pixelated, render_scale) = scene3d::scene_quality(scene);
            r.set_render_scale(render_scale);
            if r.mesh_pixelated() != pixelated {
                r.set_mesh_pixelated(pixelated);
            }
            if !pixelated && r.mesh_antialiasing() != antialiasing {
                r.set_mesh_antialiasing(antialiasing);
            }
            let cycle = crate::daynight::scene_cycle(scene).is_some();
            let light = sun.direction.normalize();
            self.spray_tint = Some(spray_tint(&sun));
            r.set_sun(sun);
            r.set_environment(environment);
            for (id, light) in scene.iter::<Light3D>().filter(|(_, l)| l.on) {
                r.light3d(&scene3d::render_light(scene, id, light));
            }
            // The first four reflection probes, each in its own slot.
            let mut probes = scene.iter::<scene3d::ReflectionProbe3D>();
            for slot in 0..reign::render::MAX_PROBES {
                let probe = probes.next().map(|(id, p)| scene3d::render_probe(scene, id, p));
                r.set_reflection_probe(slot, probe);
            }
            if self.refresh_probes_on_change {
                // What probes see: every mesh, light and transform in 3D.
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                for (id, m) in scene.iter::<MeshRenderer>() {
                    (id, m, scene.get::<scene3d::Transform3D>(id)).hash(&mut h);
                }
                for (id, l) in scene.iter::<Light3D>() {
                    (id, l, scene.get::<scene3d::Transform3D>(id)).hash(&mut h);
                }
                for (id, t) in scene.iter::<crate::terrain::Terrain3D>() {
                    (id, t, scene.get::<scene3d::Transform3D>(id)).hash(&mut h);
                }
                scene.iter::<scene3d::DirectionalLight>().for_each(|(_, l)| l.hash(&mut h));
                scene.iter::<scene3d::Environment3D>().for_each(|(_, e)| e.hash(&mut h));
                scene.iter::<crate::Clouds>().for_each(|(_, c)| c.hash(&mut h));
                let hash = h.finish();
                if self.probe_scene != Some(hash) {
                    self.probe_scene = Some(hash);
                    r.refresh_reflection_probes();
                }
            }
            // A day-night sky changes slowly: probes are captured again
            // when the light has turned about three degrees, not every
            // frame. (Clouds drifting don't recapture them.)
            if cycle {
                let moved = self.probe_light.is_none_or(|was| was.dot(light) < 0.9986);
                if moved {
                    if self.probe_light.is_some() {
                        r.refresh_reflection_probes();
                    }
                    self.probe_light = Some(light);
                }
            }
            if sky {
                // Behind everything.
                r.sky();
            }
        }
        let mut mesh_z = None;
        // 2D depth of field by layer: each sprite's depth from its `z`.
        let layers = scene3d::layer_depths(scene);
        // The wind 2D sprites with a WindSway lean in, gathered once.
        let mut wind_2d: Option<(reign::render::Wind, f32)> = None;
        let mut items = items.into_iter().peekable();
        let mut next_mesh = 0;
        loop {
            // The next of the two lists, meshes and the rest.
            let mesh = self.resident.order.get(next_mesh).copied();
            let other =
                items.next_if(|&i| mesh.is_none_or(|(z, batch, id, _)| i <= (z, false, batch, id)));
            let ((z, flat, batch, id), entry) = match (other, mesh) {
                (Some(item), _) => (item, None),
                (None, Some((z, batch, id, entry))) => {
                    next_mesh += 1;
                    ((z, false, batch, id), Some(entry as usize))
                }
                (None, None) => break,
            };
            r.set_sprite_depth(if flat { layers.map(|l| l.depth(z)) } else { None });
            if !flat {
                // Each z is a layer of its own: a new depth buffer.
                if mesh_z.is_some_and(|last| last != z) {
                    r.new_mesh_run();
                }
                mesh_z = Some(z);
                if batch == PARTICLES_3D {
                    let _t = reign::profile::scope("draw: particles");
                    self.draw_particles3d(r, db, scene, id, &seen_from);
                    continue;
                }
                if batch == OCEAN {
                    if let Some(o) = scene.get::<crate::ocean::Ocean3D>(id) {
                        let mut ocean = crate::ocean::render_ocean(scene, id, o, seconds);
                        self.wakes.update(scene, ocean.seconds);
                        ocean.wakes = self.wakes.trails();
                        let waves = ocean.waves.clone();
                        let (sea_level, bounds, clock, foam) =
                            (ocean.sea_level, ocean.bounds, ocean.seconds, ocean.foam);
                        let wind = crate::ocean_spray::steady_wind(scene);
                        let settings = crate::ocean_spray::Settings::of(scene, wind);
                        let detail = reign::render::OceanDetail {
                            foam: settings.detailed_foam,
                            wind: wind.length(),
                        };
                        r.ocean_detailed(ocean, detail);
                        self.draw_splashes(r, scene, &seen_from);
                        let ground = |x: f32, z: f32| {
                            let fx = |v: f32| reign::core::Fx::from_raw((v * 256.0).round() as i32);
                            crate::terrain::height_at(scene, fx(x), fx(z)).map(|h| h.to_f32())
                        };
                        let rocks = if settings.shore_spray > 0.0 {
                            crate::ocean_spray::rocks(scene, sea_level)
                        } else {
                            Vec::new()
                        };
                        let sea = crate::ocean_spray::Sea {
                            waves: &waves,
                            sea_level,
                            bounds,
                            foam,
                            wind,
                            settings,
                            eye: seen_from.eye,
                            forward: (seen_from.target - seen_from.eye).normalize(),
                            ground: &ground,
                            rocks: &rocks,
                        };
                        self.draw_spray(r, &sea, clock, &seen_from);
                    }
                    continue;
                }
                if batch == DECAL {
                    if let Some(d) = scene.get::<crate::Decal3D>(id) {
                        let _t = reign::profile::scope("draw: decals");
                        self.draw_decal(r, db, scene, id, d);
                    }
                    continue;
                }
                if batch == TERRAIN {
                    if let Some(t) = scene.get::<crate::terrain::Terrain3D>(id) {
                        self.draw_terrain(r, db, scene, id, t);
                    }
                    continue;
                }
                if batch == FOLIAGE {
                    if let Some(f) = scene.get::<crate::foliage::Foliage>(id) {
                        let _t = reign::profile::scope("draw: foliage");
                        self.draw_foliage(r, db, scene, id, f, &seen_from);
                    }
                    continue;
                }
                // Resident: everything worked out already.
                let resident = entry.map(|i| &self.resident.entries[i]);
                if let Some(e) = resident.filter(|e| !e.parts.is_empty()) {
                    let mut flags = e.flags;
                    let (mesh, parts) = match e.lod.as_ref().filter(|_| lod_enabled()) {
                        Some(lod) => match (lod.pick(&seen_from), lod.levels.last()) {
                            (Some(level), _) => (level.mesh, &level.parts),
                            // Too small to see, but its shadow may not be:
                            // the simplest level, into shadow maps only.
                            (None, Some(last)) if flags.cast_shadows => {
                                flags.shadow_only = true;
                                (last.mesh, &last.parts)
                            }
                            _ => continue,
                        },
                        None => (e.mesh, &e.parts),
                    };
                    for &(submesh, material) in parts {
                        let mut flags = flags;
                        if let Some(plant) = &e.plant
                            && let Some((sway, pushed)) =
                                plant.sway(self.material_winds.get(&material))
                        {
                            flags.sway = Some(sway);
                            flags.bends = pushed;
                        }
                        r.draw_submesh_skinned(
                            mesh,
                            submesh,
                            material,
                            &e.model,
                            e.tint,
                            flags,
                            &[],
                        );
                    }
                    continue;
                }
                if let Some(m) = scene.get::<MeshRenderer>(id) {
                    let mut mesh = self.mesh_of(r, db, m);
                    let model = scene3d::world_matrix(scene, id);
                    if let Some(lod) = scene.get::<scene3d::LodGroup>(id) {
                        let share = r.mesh_bounds(mesh).map_or(1.0, |(centre, radius)| {
                            let stretch = [Vec3::X, Vec3::Y, Vec3::Z]
                                .map(|a| model.transform_vector(a).length())
                                .into_iter()
                                .fold(0.0, f32::max);
                            seen_from.screen_share(model.transform_point(centre), radius * stretch)
                        });
                        // Too small to see: not drawn at all.
                        let Some(level) = lod.level(share) else { continue };
                        mesh = self.lod_mesh(r, db, m, mesh, level).0;
                    }
                    let flags = reign::render::MeshFlags {
                        cast_shadows: m.cast_shadows,
                        receive_shadows: m.receive_shadows,
                        ..Default::default()
                    };
                    let tint = scene3d::color(m.color);
                    // The model's own materials, by part, if it has any.
                    let own: Vec<Option<usize>> = if m.mesh.is_none() {
                        Vec::new()
                    } else {
                        db.load(m.mesh).map_or_else(
                            |_| Vec::new(),
                            |asset| asset.submeshes.iter().map(|s| s.material_index).collect(),
                        )
                    };
                    // A rigged model's pose, as skin matrices.
                    let joints = if m.mesh.is_none() {
                        None
                    } else {
                        let _t = reign::profile::scope("draw: poses");
                        db.load(m.mesh).ok().and_then(|asset| scene3d::pose(scene, id, &asset))
                    }
                    .unwrap_or_default();
                    for submesh in 0..r.submesh_count(mesh) {
                        // A material for this part, then one for the whole
                        // renderer, then the model's own, then plain white.
                        let chosen = m.materials.get(submesh).copied().filter(|h| !h.is_none());
                        let material = match (chosen, own.get(submesh).copied().flatten()) {
                            (Some(h), _) => self.material_of(r, db, h),
                            (None, _) if !m.material.is_none() => {
                                self.material_of(r, db, m.material)
                            }
                            (None, Some(index)) => self
                                .model_material(r, db, m.mesh, index)
                                .unwrap_or_else(|| r.default_material()),
                            (None, None) => r.default_material(),
                        };
                        let mut flags = flags;
                        let winds = &self.material_winds;
                        if let Some((sway, pushed)) =
                            plant_sway(r, scene, id, mesh, &model, winds.get(&material))
                        {
                            flags.sway = Some(sway);
                            flags.bends = pushed;
                        }
                        r.draw_submesh_skinned(
                            mesh, submesh, material, &model, tint, flags, &joints,
                        );
                    }
                }
                continue;
            }
            if batch == GRASS_FRONT {
                self.foliage2d.draw(r, id, true, view);
                continue;
            }
            if scene.get::<crate::Foliage2D>(id).is_some() {
                self.foliage2d.draw(r, id, false, view);
            }
            if let Some(ui) = &world_ui
                && scene
                    .get::<crate::ui::Canvas>(id)
                    .is_some_and(|c| c.render_mode == crate::ui::RenderMode::World)
            {
                let mut tex =
                    |r: &mut Renderer, h: Handle<Texture>| self.texture(r, db, h).map(|(t, _)| t);
                crate::ui::draw::draw_world_canvas(r, db, scene, ui, id, &mut tex);
            }
            let world = scene.world_transform(id);
            let pos = world.position;
            let look = Look::of(&world);
            // Behind its own object.
            if let Some(trail) = scene.get::<TrailRenderer>(id) {
                trail::draw(r, trail, pos);
            }
            // Tilemaps stay on their grid: they ignore rotation and scale,
            // as their colliders do.
            if let Some(tm) = scene.get::<TilemapRenderer>(id) {
                let at = (pos.x.round_px(), pos.y.round_px());
                self.draw_tilemap(r, db, tm, at, view);
            }
            let (x, y) = (pos.x.to_f32(), pos.y.to_f32());
            let t: Transform = scene.transform(id).copied().unwrap_or_default();
            if let Some(image) = scene.get::<Image>(id)
                && let Some((tex, d)) = self.texture(r, db, image.texture)
            {
                let (w, h) = r.texture_size(tex).unwrap_or((0, 0));
                let (w, h) = (w as f32, h as f32);
                let d = d as f32;
                r.sprite(tex, [0.0, 0.0, w, h], x, y, w / d, h / d, t.flip_x, Color::WHITE);
                look.turn(r, (x, y));
            }
            if let Some(sr) = scene.get::<SpriteRenderer>(id)
                && let Some(frame) = current_frame(db, sr, scene.get::<Animator>(id))
                && let Some((tex, _)) = self.texture(r, db, frame.sheet.texture)
                && frame.rect[2] > 0
                && frame.rect[3] > 0
            {
                self.sync_material(r, db, &frame.sheet, tex);
                let d = frame.sheet.density.max(1) as f32;
                let [sx, sy, sw, sh] = frame.rect.map(|v| v as f32);
                // Drawn size in world pixels, and how much that stretches it.
                let w = if sr.size[0] > 0 { sr.size[0] as f32 } else { sw / d };
                let h = if sr.size[1] > 0 { sr.size[1] as f32 } else { sh / d };
                let (kx, ky) = (w / sw, h / sh);
                let (px, py) = (frame.pivot[0] as f32 * kx, frame.pivot[1] as f32 * ky);
                let left = if t.flip_x { x - (w - px) } else { x - px };
                let c = sr.color;
                let tint = Color::rgba8(c.r, c.g, c.b, c.a);
                r.sprite(tex, [sx, sy, sw, sh], left, y - py, w, h, t.flip_x, tint);
                if let Some(sway) = scene.get::<crate::WindSway>(id) {
                    let (wind, time) = wind_2d.get_or_insert_with(|| {
                        let zones = crate::wind::sources(scene);
                        let time = self.wind_time.unwrap_or_else(reign::render::wind_seconds);
                        (reign::render::Wind { zones, ..Default::default() }, time)
                    });
                    let s = crate::wind::SwaySettings::of(sway);
                    let tall = if s.height > 0.0 { s.height } else { h };
                    let mut lean = crate::wind::sprite_lean(&s, wind, x, tall, *time);
                    if s.interactive {
                        let base = y - py + h;
                        lean = self.foliage2d.lean(id, x, base, tall, lean, s.stiffness);
                    }
                    r.sway_sprite(lean);
                }
                look.turn(r, (x, y));
            }
            if let Some(text) = scene.get::<Text>(id) {
                // Screen text counts from the view's corner, wherever the
                // camera is.
                // Under a zoomed game camera it keeps its screen size.
                let zoom = if text.screen { self.screen_zoom.unwrap_or(1.0) } else { 1.0 };
                // On whole screen pixels either way.
                let at = if text.screen {
                    ((view[0] * zoom + x).round() / zoom, (view[1] * zoom + y).round() / zoom)
                } else {
                    (x.round(), y.round())
                };
                self.draw_text(r, db, text, at, 1.0 / zoom, look);
            }
        }
        r.set_sprite_depth(None);
        self.draw_lights(r, scene);
        self.particles.draw(r, scene, db);
    }

    /// The overlay canvases in the 2D Scene view: laid out for a `screen`
    /// the game window's size, over the game camera's view, with a faint
    /// outline of that screen.
    pub fn draw_ui_in_scene(
        &mut self,
        r: &mut Renderer,
        scene: &Scene,
        db: &AssetDb,
        screen: (u32, u32),
    ) {
        let Some([x, y, w, h]) = crate::ui::edit::screen_outline(scene, screen) else { return };
        let mut tex = |r: &mut Renderer, h: Handle<Texture>| self.texture(r, db, h).map(|(t, _)| t);
        crate::ui::edit::draw_in_scene(r, db, scene, screen, &mut tex);
        let c = Color::rgba8(255, 255, 255, 60);
        let corners = [(x, y), (x + w, y), (x + w, y + h), (x, y + h)];
        for i in 0..4 {
            r.line(corners[i], corners[(i + 1) % 4], 1.0, c);
        }
    }

    /// The Canvas tab's design view of `canvas` with `showing` shown,
    /// over the whole of `r`'s frame (a sibling renderer of its own size).
    pub fn draw_ui_design(
        &mut self,
        r: &mut Renderer,
        scene: &Scene,
        db: &AssetDb,
        canvas: ObjectId,
        showing: Option<ObjectId>,
    ) {
        let mut tex = |r: &mut Renderer, h: Handle<Texture>| self.texture(r, db, h).map(|(t, _)| t);
        crate::ui::edit::draw_design(r, db, scene, canvas, showing, &mut tex);
    }

    /// The overlay canvases, over the whole window at its own size.
    pub fn draw_ui(&mut self, r: &mut Renderer, scene: &Scene, db: &AssetDb) {
        if scene.iter::<crate::ui::Canvas>().next().is_none() {
            return;
        }
        let screen = crate::ui::host::screen_fx(r.screen_size());
        let layout = crate::ui::layout::layout(scene, screen, &crate::ui::layout::font_cells);
        let mut tex = |r: &mut Renderer, h: Handle<Texture>| self.texture(r, db, h).map(|(t, _)| t);
        crate::ui::draw::draw_overlay(r, db, scene, &layout, &mut tex);
    }

    /// The game's frame, as Play shows it: everything from the first
    /// camera, over its `background` or else `clear`, presented. Returns the view's origin in world
    /// pixels.
    pub fn draw_game(
        &mut self,
        r: &mut Renderer,
        scene: &Scene,
        db: Option<&AssetDb>,
        clear: Color,
    ) -> (f32, f32) {
        let (origin, zoom) = camera_view(scene);
        r.set_offset(-origin.0, -origin.1);
        r.set_draw_scale(zoom);
        if let Some(db) = db {
            let view = [origin.0, origin.1, VIEW_WIDTH as f32 / zoom, VIEW_HEIGHT as f32 / zoom];
            self.screen_zoom = Some(zoom);
            {
                let _t = reign::profile::scope("draw: gather the scene");
                self.draw_objects(r, scene, db, view, None);
            }
            self.screen_zoom = None;
            let _t = reign::profile::scope("draw: gather the UI");
            self.draw_ui(r, scene, db);
        }
        // The showing camera's own background, if it has one.
        let clear = scene
            .iter::<Camera>()
            .min_by_key(|(id, camera)| (std::cmp::Reverse(camera.priority), *id))
            .and_then(|(_, camera)| camera.background)
            .map_or(clear, |c| Color::rgb8(c.r, c.g, c.b));
        r.present(clear);
        origin
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene3d::{Shape, Transform3D};
    use reign::core::{Fx, FxVec3};
    use reign::render::{VIEW_HEIGHT, VIEW_WIDTH, wgpu::TextureFormat};

    /// After every kind of change, the mesh list brought up to date is the
    /// one made from nothing.
    #[test]
    fn the_kept_mesh_list_is_what_a_new_one_would_be() {
        let size = (VIEW_WIDTH, VIEW_HEIGHT);
        let mut r =
            match pollster::block_on(Renderer::headless(size, TextureFormat::Rgba8UnormSrgb)) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("No GPU adapter available ({e}): skipping the mesh list test");
                    return;
                }
            };
        let dir = std::env::temp_dir().join(format!("reign_mesh_list_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = AssetDb::loose(&dir).unwrap();
        let mut sprites = Sprites::default();
        let list = |r: &mut Renderer, sprites: &mut Sprites, scene: &Scene| {
            sprites.refresh_resident(r, scene, &db);
            let l = &sprites.resident;
            format!("{:#?} {:?} {}", l.entries, l.order, l.interactive)
        };
        let at = |x, y, z| Transform3D::at(FxVec3::from_units(x, y, z));
        let mut scene = Scene::new();
        let tree = scene.spawn("Tree");
        scene.insert(tree, at(1, 0, 0));
        scene.insert(tree, crate::WindSway::default());
        let mut ids = Vec::new();
        for i in 0..12 {
            let id = if i < 3 { scene.spawn_child(tree, "Part") } else { scene.spawn("Thing") };
            scene.insert(id, at(i, i, 0));
            let shape = if i % 2 == 0 { Shape::Cube } else { Shape::Sphere };
            scene.insert(id, MeshRenderer { shape, ..Default::default() });
            ids.push(id);
        }
        let first = scene.clone();
        type Change = fn(&mut Scene, &[ObjectId], ObjectId);
        let changes: [Change; 20] = [
            |_, _, _| (),
            |s, ids, _| s.get_mut::<Transform3D>(ids[5]).unwrap().position.x += Fx::ONE,
            |s, _, tree| {
                s.get_mut::<Transform3D>(tree).unwrap().rotation = FxVec3::from_units(0, 30, 0);
            },
            |s, _, tree| {
                s.get_mut::<Transform3D>(tree).unwrap().scale = FxVec3::from_units(2, 3, 2);
            },
            |s, ids, _| s.get_mut::<Transform3D>(ids[1]).unwrap().position.y += Fx::from_px(9),
            |s, ids, _| s.get_mut::<MeshRenderer>(ids[4]).unwrap().shape = Shape::Sphere,
            |s, ids, _| s.object_mut(ids[6]).unwrap().transform.z = 3,
            |s, ids, _| s.object_mut(ids[7]).unwrap().active = false,
            |s, _, tree| s.object_mut(tree).unwrap().active = false,
            |s, _, tree| s.object_mut(tree).unwrap().active = true,
            |s, ids, tree| assert!(s.set_parent(ids[8], Some(tree), None)),
            |s, ids, _| assert!(s.despawn(ids[9])),
            |s, _, tree| {
                let id = s.spawn_child(tree, "New, in the empty slot");
                s.insert(id, MeshRenderer::default());
            },
            |s, _, tree| assert!(s.remove::<Transform3D>(tree).is_some()),
            // Another seat's, hidden here: everything under it goes.
            |s, _, tree| {
                s.insert(tree, crate::seat::PlayerSeat { seat: 200 });
                s.insert(tree, crate::seat::SeatView::default());
            },
            |s, ids, _| s.get_mut::<MeshRenderer>(ids[1]).unwrap().shape = Shape::Cube,
            |s, _, tree| {
                s.get_mut::<crate::seat::SeatView>(tree).unwrap().show =
                    crate::seat::SeatShow::OthersOnly;
            },
            |s, _, tree| {
                s.get_mut::<crate::seat::SeatView>(tree).unwrap().show =
                    crate::seat::SeatShow::ShadowForOwner;
            },
            |s, _, tree| {
                let local = crate::seat::local_seat();
                s.get_mut::<crate::seat::PlayerSeat>(tree).unwrap().seat = local;
            },
            |s, _, tree| assert!(s.remove::<crate::seat::SeatView>(tree).is_some()),
        ];
        for (n, change) in changes.into_iter().enumerate() {
            change(&mut scene, &ids, tree);
            let kept = list(&mut r, &mut sprites, &scene);
            sprites.resident = Resident::default();
            let new = list(&mut r, &mut sprites, &scene);
            assert!(kept == new, "change {n}: kept\n{kept}\nnew\n{new}");
        }
        // Play stopped: back to another scene's objects.
        let kept = list(&mut r, &mut sprites, &first);
        sprites.resident = Resident::default();
        assert!(kept == list(&mut r, &mut sprites, &first));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
