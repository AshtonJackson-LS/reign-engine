//! An ocean: a sea of rolling Gerstner waves out to the horizon, drawn in a
//! run of meshes after its opaque meshes and before its transparent ones.
//!
//! The surface is a radial grid round the camera, its rings further apart
//! the further out they are (so it's finest where it's seen closest), moved
//! by the sum of up to [`MAX_OCEAN_WAVES`] Gerstner waves in the vertex
//! shader. A wave too short for the rings it's on is faded out there, so
//! far water doesn't shimmer. The fragment shader works the waves' normal
//! and how much they bunch up (the Jacobian, for foam on crests) out per
//! pixel, adds small ripples, and shades it:
//!
//! - Fresnel between what's under the surface and what it reflects: the
//!   environment's sky (or a reflection probe), the sun's glow and the
//!   clouds, with the sun's own glint;
//! - light through the backs of waves facing away from the sun, brightest
//!   on their crests (a cheap subsurface scattering);
//! - the world under the water, read from a copy of the run so far and
//!   bent by the waves, dimmed and tinted by how much water the eye looks
//!   through (from the run's depth buffer), shallow colour to deep;
//! - foam on crests, along shores (where the water is shallow over
//!   something) and round [`Floater`]s;
//! - the sun's shadows, cloud shadows and the fog, as meshes get them.
//!
//! After the colour, the surface's depth is drawn into the run, so
//! transparent meshes behind it are hidden and depth of field and
//! volumetric fog see it. A frame without an ocean runs none of this and
//! allocates nothing for it.
//!
//! Moving floating things leave [`WakeTrail`]s: foam along where they've
//! been, the two arms of a Kelvin wake (19.5 degrees either side of their
//! path) raised a little and foamy, and foam at their bows. Up to
//! [`MAX_WAKE_SEGMENTS`] pieces of trail, the nearest the camera's first,
//! are passed to the shader, which skips any too far from a pixel.
//!
//! When the camera's near plane dips below the waves (see [`underwater`]),
//! the surface seen from below shows Snell's window (the sky, squeezed
//! into a cone [`SNELL_WINDOW_DEGREES`] round straight up, and outside it
//! a dim mirror of the deep), and after the run's transparent meshes one
//! more pass fills the water with blue-green fog by distance, dims light
//! with depth, plays caustics over what's under the water and draws soft
//! shafts of sunlight from above. A pixel whose bit of the near plane is
//! above the waves is left as it was, with a thin meniscus line where the
//! surface crosses the near plane. Above the water none of it runs.
//!
//! [`displacement`] and [`height_at`] are the same waves on the CPU, for
//! tests and anything else that needs the drawn surface.

use crate::color::Color;
use crate::math3d::{Mat4, Vec3};

/// The most waves an ocean sums; later ones are left out.
pub const MAX_OCEAN_WAVES: usize = 8;
/// The most floating objects foam rings round.
pub const MAX_FLOATERS: usize = 16;
/// Rings of the surface's grid and corners round each.
const RINGS: u32 = 300;
const SEGMENTS: u32 = 192;
/// The innermost ring, as a share of how far the grid reaches.
const INNER: f32 = 1.0 / 12000.0;

/// Steps [`height_at`] takes towards the water over a point.
pub const ITERATIONS: usize = 4;
/// The most pieces of wake trail drawn; the nearest the camera's are kept.
pub const MAX_WAKE_SEGMENTS: usize = 64;
/// How long a wake lasts, in seconds: it fades out over this long.
pub const WAKE_SECONDS: f32 = 6.0;
/// How much more slowly light goes through water than air.
pub const WATER_IOR: f32 = 1.333;
/// How far from straight up the sky shows through the surface, seen from
/// under it: asin(1 / [`WATER_IOR`]), about 48.6 degrees.
pub const SNELL_WINDOW_DEGREES: f32 = 48.6;

/// A point a floating thing passed, `age` seconds ago, at `speed` units a
/// second (across the water).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WakePoint {
    /// World x and z.
    pub position: [f32; 2],
    pub speed: f32,
    pub age: f32,
}

/// Where one floating thing has been: its wake.
#[derive(Clone, Debug, PartialEq)]
pub struct WakeTrail {
    /// Newest first; the first is where it is now.
    pub points: Vec<WakePoint>,
    /// Half its width across the water, in units.
    pub half_width: f32,
}

/// One Gerstner wave, as it is this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OceanWave {
    /// Which way it rolls across the world (x, z), normalised.
    pub direction: [f32; 2],
    /// Crest to crest, in units.
    pub wavelength: f32,
    /// How far its crests rise above (and troughs fall below) the sea.
    pub amplitude: f32,
    /// How far the water moves along `direction` and back: what bunches
    /// its crests up and spreads its troughs out.
    pub horizontal: f32,
    /// Where it is in its cycle now, in radians: the angle at the world's
    /// origin.
    pub phase: f32,
}

impl OceanWave {
    fn k(&self) -> f32 {
        std::f32::consts::TAU / self.wavelength.max(1e-3)
    }
}

/// Something floating that foam gathers round: a footprint on the water,
/// a box turned round y with rounded corners.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Floater {
    pub position: Vec3,
    /// Half its width (its own x) and depth (its own z), in units.
    pub half: [f32; 2],
    /// How far its corners are rounded: a ball is all round, no half.
    pub round: f32,
    /// How far it's turned round y, in radians, as a 3D object turns:
    /// +z towards +x.
    pub yaw: f32,
}

/// A frame's ocean: see the module docs.
#[derive(Clone, Debug, PartialEq)]
pub struct Ocean {
    /// The calm sea's height.
    pub sea_level: f32,
    /// The first [`MAX_OCEAN_WAVES`] are drawn.
    pub waves: Vec<OceanWave>,
    /// A clock for ripples and foam drifting, in seconds.
    pub seconds: f32,
    /// What deep water looks like, and shallow water over something.
    pub deep_color: Color,
    pub shallow_color: Color,
    /// The colour sunlight takes through the waves.
    pub scatter_color: Color,
    /// How bright that is: 1 is about Sea of Thieves.
    pub scatter: f32,
    /// How much foam gathers on crests, 0..1.
    pub foam: f32,
    /// How far out from a shore foam reaches, in units of water depth.
    pub shore_foam: f32,
    /// How far the eye sees through the water, in units: light dims to
    /// about a third over this much.
    pub clarity: f32,
    /// How far the waves bend what's seen through them.
    pub refraction: f32,
    /// How strong the small ripples are, 0..1.
    pub ripples: f32,
    /// Only inside this box (min x, min z, max x, max z); `None` reaches
    /// the horizon.
    pub bounds: Option<[f32; 4]>,
    /// The first [`MAX_FLOATERS`] get foam rings.
    pub floaters: Vec<Floater>,
    /// Wakes behind moving floating things.
    pub wakes: Vec<WakeTrail>,
}

impl Default for Ocean {
    fn default() -> Self {
        Ocean {
            sea_level: 0.0,
            waves: Vec::new(),
            seconds: 0.0,
            deep_color: Color::rgb8(8, 38, 72),
            shallow_color: Color::rgb8(40, 190, 180),
            scatter_color: Color::rgb8(40, 230, 190),
            scatter: 1.0,
            foam: 0.5,
            shore_foam: 1.5,
            clarity: 6.0,
            refraction: 1.0,
            ripples: 0.5,
            bounds: None,
            floaters: Vec::new(),
            wakes: Vec::new(),
        }
    }
}

/// Whether a camera whose view-projection undoes as `inverse`, from
/// `eye`, sees any of the ocean from below: its eye or a corner or edge
/// of its near plane is under the waves there.
pub fn underwater(ocean: &Ocean, inverse: &Mat4, eye: Vec3) -> bool {
    let mut points = vec![eye];
    for y in [-1.0, 0.0, 1.0] {
        for x in [-1.0, 0.0, 1.0] {
            points.push(inverse.transform_point(Vec3::new(x, y, 0.0)));
        }
    }
    points.iter().any(|p| {
        let inside = ocean
            .bounds
            .is_none_or(|[x0, z0, x1, z1]| p.x >= x0 && p.x <= x1 && p.z >= z0 && p.z <= z1);
        inside && p.y < ocean.sea_level + height_at(&ocean.waves, p.x, p.z)
    })
}

/// How much light gets through the surface from the air, seen from under
/// the water along a ray `cos_up` from the surface's normal (1 straight
/// up): Fresnel's equations for unpolarised light, and none at all
/// outside Snell's window, where the surface is a mirror. Matches
/// `ocean_snell` in the shader.
pub fn snell_window(cos_up: f32) -> f32 {
    let ci = cos_up.clamp(0.0, 1.0);
    let si = (1.0 - ci * ci).sqrt();
    let st = WATER_IOR * si;
    if st >= 1.0 {
        return 0.0;
    }
    let ct = (1.0 - st * st).sqrt();
    let (n1, n2) = (WATER_IOR, 1.0);
    let rs = (n1 * ci - n2 * ct) / (n1 * ci + n2 * ct);
    let rp = (n1 * ct - n2 * ci) / (n1 * ct + n2 * ci);
    1.0 - 0.5 * (rs * rs + rp * rp)
}

/// How quickly each of red, green and blue fades through the water, per
/// unit, seen from under it: reds first, so the deep is blue-green, all
/// slower the clearer the water.
pub fn underwater_absorption(ocean: &Ocean) -> [f32; 3] {
    let [r, g, b, _] = ocean.shallow_color.to_linear();
    let reach = ocean.clarity.max(0.05) * 3.0;
    [r, g, b].map(|c| (0.4 + 3.0 * (1.0 - c).powi(2)) / reach)
}

/// How much of what's `distance` units away is still seen through the
/// water (the rest is the water's own colour), for each channel.
pub fn underwater_transmittance(absorption: [f32; 3], distance: f32) -> [f32; 3] {
    absorption.map(|a| (-a * distance.max(0.0)).exp())
}

/// The wakes as the shader takes them: each piece of trail between two
/// points, newest end first, as (x, z, older x, older z) and (speed, age,
/// half width, older age); the trails nearest `eye` first, up to
/// [`MAX_WAKE_SEGMENTS`] pieces, any older than [`WAKE_SECONDS`] left out.
pub fn wake_segments(wakes: &[WakeTrail], eye: Vec3) -> Vec<[[f32; 4]; 2]> {
    let mut order: Vec<&WakeTrail> = wakes.iter().filter(|w| w.points.len() > 1).collect();
    let away = |w: &WakeTrail| {
        let [x, z] = w.points[0].position;
        (x - eye.x).powi(2) + (z - eye.z).powi(2)
    };
    order.sort_by(|a, b| away(a).total_cmp(&away(b)));
    let mut out = Vec::new();
    for w in order {
        for pair in w.points.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            if a.age >= WAKE_SECONDS || out.len() == MAX_WAKE_SEGMENTS {
                break;
            }
            out.push([
                [a.position[0], a.position[1], b.position[0], b.position[1]],
                [a.speed.max(b.speed), a.age, w.half_width.max(0.05), b.age],
            ]);
        }
    }
    out
}

/// How much of `wave` a grid `spacing` units apart can show: none below
/// about two of its cells a wavelength. Matches `ocean_filter` in the
/// shader.
#[cfg(test)]
fn filter(wave: &OceanWave, spacing: f32) -> f32 {
    let x = wave.wavelength / spacing.max(1e-4);
    let t = ((x - 2.0) / 2.0).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Where the water that's at rest over (`x`, `z`) has been carried by the
/// waves, as an offset (y is its height above the sea), and the surface's
/// normal there.
pub fn displacement(waves: &[OceanWave], x: f32, z: f32) -> (Vec3, Vec3) {
    let (offset, dx, dz) = surface(waves, x, z);
    (offset, dz.cross(dx).normalize())
}

/// The offset, and how the carried point moves with x and with z.
fn surface(waves: &[OceanWave], x: f32, z: f32) -> (Vec3, Vec3, Vec3) {
    let (mut offset, mut dx, mut dz) = (Vec3::ZERO, Vec3::X, Vec3::Z);
    for w in waves.iter().take(MAX_OCEAN_WAVES) {
        let [ax, az] = w.direction;
        let k = w.k();
        let theta = k * (ax * x + az * z) + w.phase;
        let (s, c) = theta.sin_cos();
        let (a, h) = (w.amplitude, w.horizontal);
        offset = offset + Vec3::new(h * ax * c, a * s, h * az * c);
        dx = dx + Vec3::new(-h * k * ax * ax * s, a * k * ax * c, -h * k * ax * az * s);
        dz = dz + Vec3::new(-h * k * ax * az * s, a * k * az * c, -h * k * az * az * s);
    }
    (offset, dx, dz)
}

/// How much the waves squeeze the water at rest over (`x`, `z`) together:
/// the Jacobian of where they carry it, 1 on a flat sea, smaller where
/// crests bunch up (below about 0.5 one is steep enough to break), 0 or
/// less where they'd fold over. Returns it and where that water is
/// carried to ([`displacement`]'s offset). For spray off breaking crests.
pub fn crest(waves: &[OceanWave], x: f32, z: f32) -> (Vec3, f32) {
    let (offset, dx, dz) = surface(waves, x, z);
    (offset, dx.x * dz.z - dx.z * dz.x)
}

/// The surface's height above the sea at world (`x`, `z`): the water there
/// came from somewhere else, so the place it came from is found first, by
/// Newton's method from a first guess (a plain step where the waves bunch
/// up too much for it). The simulation's fixed-point waves take the same
/// steps.
pub fn height_at(waves: &[OceanWave], x: f32, z: f32) -> f32 {
    let (mut gx, mut gz) = (x, z);
    for step in 0..ITERATIONS {
        let (o, dx, dz) = surface(waves, gx, gz);
        let (rx, rz) = (gx + o.x - x, gz + o.z - z);
        let det = dx.x * dz.z - dz.x * dx.z;
        if step == 0 || det < 0.1 {
            gx -= rx;
            gz -= rz;
        } else {
            gx -= (dz.z * rx - dz.x * rz) / det;
            gz -= (dx.x * rz - dx.z * rx) / det;
        }
    }
    surface(waves, gx, gz).0.y
}

/// The grid: rings of `SEGMENTS` corners round the camera, from
/// `INNER` to 1 (the far edge), each `x, z, spacing` with spacing the
/// distance to its neighbours, all as shares of the grid's reach.
fn grid() -> (Vec<[f32; 3]>, Vec<u32>) {
    let grow = 1.0 + std::f32::consts::TAU / SEGMENTS as f32;
    // Rings from INNER outwards, each `grow` times the last, stretched at
    // the end to land on 1.
    let natural = (1.0 / INNER).ln() / grow.ln();
    let step = natural / RINGS as f32;
    let mut vertices = vec![[0.0, 0.0, INNER]];
    for ring in 0..=RINGS {
        let r = INNER * grow.powf(ring as f32 * step);
        let spacing = r * std::f32::consts::TAU / SEGMENTS as f32 * step.max(1.0);
        for s in 0..SEGMENTS {
            let a = s as f32 / SEGMENTS as f32 * std::f32::consts::TAU;
            vertices.push([r * a.cos(), r * a.sin(), spacing]);
        }
    }
    let mut indices = Vec::new();
    let at = |ring: u32, s: u32| 1 + ring * SEGMENTS + s % SEGMENTS;
    // Counter-clockwise from above (y up, z towards the viewer).
    for s in 0..SEGMENTS {
        indices.extend([0, at(0, s + 1), at(0, s)]);
    }
    for ring in 0..RINGS {
        for s in 0..SEGMENTS {
            let (a, b, c, d) = (at(ring, s), at(ring, s + 1), at(ring + 1, s), at(ring + 1, s + 1));
            indices.extend([a, b, d, a, d, c]);
        }
    }
    (vertices, indices)
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuWave {
    wave: [f32; 4],
    size: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct OceanUniform {
    view_projection: [[f32; 4]; 4],
    inverse: [[f32; 4]; 4],
    eye: [f32; 4],
    centre: [f32; 4],
    bounds: [f32; 4],
    deep: [f32; 4],
    shallow: [f32; 4],
    scatter: [f32; 4],
    foam: [f32; 4],
    water: [f32; 4],
    wind: [f32; 4],
    pixels: [f32; 4],
    under: [f32; 4],
    absorb: [f32; 4],
    haze: [f32; 4],
    wake: [f32; 4],
    detail: [f32; 4],
    waves: [GpuWave; MAX_OCEAN_WAVES],
    floaters: [[f32; 4]; 2 * MAX_FLOATERS],
    wakes: [[f32; 4]; 2 * MAX_WAKE_SEGMENTS],
}

/// Where an ocean is seen from: the run's camera.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct OceanView {
    pub view_projection: Mat4,
    pub eye: Vec3,
    /// How far the camera sees: the grid reaches nearly that far.
    pub far: f32,
    /// Its foam's detail.
    pub detail: OceanDetail,
}

/// Finer foam for an ocean (presentation only), set with
/// [`crate::Renderer::ocean_detailed`]. The default, off, is the plain
/// foam [`crate::Renderer::ocean`] draws.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OceanDetail {
    /// Multi-scale foam: lace, streaks along the wind and patches, foam
    /// that lingers behind breaking crests and drifts with the water, and
    /// bubbles near the camera.
    pub foam: bool,
    /// How hard the wind blows, in units a second: stronger stretches the
    /// streaks and lays them over more of the sea.
    pub wind: f32,
}

fn uniform(ocean: &Ocean, view: &OceanView, size: (u32, u32)) -> OceanUniform {
    let waves: Vec<&OceanWave> = ocean.waves.iter().take(MAX_OCEAN_WAVES).collect();
    let height: f32 = waves.iter().map(|w| w.amplitude.abs()).sum();
    let wind = waves
        .iter()
        .max_by(|a, b| (a.amplitude * a.wavelength).total_cmp(&(b.amplitude * b.wavelength)))
        .map_or([1.0, 0.0], |w| w.direction);
    let lin = |c: Color| {
        let [r, g, b, _] = c.to_linear();
        [r, g, b, 1.0]
    };
    let [sr, sg, sb, _] = lin(ocean.scatter_color);
    let bounds = ocean.bounds.unwrap_or([-1e9, -1e9, 1e9, 1e9]);
    let reach = (view.far * 0.95).clamp(50.0, 20_000.0);
    let floaters: Vec<&Floater> = ocean.floaters.iter().take(MAX_FLOATERS).collect();
    let inverse = view.view_projection.inverse().unwrap_or(Mat4::IDENTITY);
    let under = underwater(ocean, &inverse, view.eye);
    let [ar, ag, ab] = underwater_absorption(ocean);
    let [dr, dg, db, _] = lin(ocean.deep_color);
    let [hr, hg, hb, _] = lin(ocean.shallow_color);
    let haze = |d: f32, h: f32| d * 0.65 + h * 0.35;
    let segments = wake_segments(&ocean.wakes, view.eye);
    OceanUniform {
        view_projection: view.view_projection.cols,
        inverse: inverse.cols,
        eye: [view.eye.x, view.eye.y, view.eye.z, ocean.seconds],
        centre: [view.eye.x, view.eye.z, ocean.sea_level, reach],
        bounds,
        deep: lin(ocean.deep_color),
        shallow: lin(ocean.shallow_color),
        scatter: [sr, sg, sb, ocean.scatter.max(0.0)],
        foam: [ocean.foam.clamp(0.0, 1.0), ocean.shore_foam.max(0.0), 0.0, 0.0],
        water: [
            ocean.clarity.max(0.05),
            ocean.refraction.max(0.0),
            ocean.ripples.clamp(0.0, 1.0),
            waves.len() as f32,
        ],
        wind: [wind[0], wind[1], height.max(1e-3), floaters.len() as f32],
        pixels: [size.0 as f32, size.1 as f32, 1.0 / size.0 as f32, 1.0 / size.1 as f32],
        under: [if under { 1.0 } else { 0.0 }, WATER_IOR, 1.0, 1.0],
        absorb: [ar, ag, ab, 1.0],
        haze: [haze(dr, hr), haze(dg, hg), haze(db, hb), 0.0],
        wake: [segments.len() as f32, WAKE_SECONDS, 0.0, 0.0],
        detail: if view.detail.foam {
            let swell = waves
                .iter()
                .max_by(|a, b| {
                    (a.amplitude * a.wavelength).total_cmp(&(b.amplitude * b.wavelength))
                })
                .map_or(20.0, |w| w.wavelength.max(1.0));
            [1.0, swell, (view.detail.wind / 8.0).clamp(0.0, 3.0), 0.0]
        } else {
            [0.0; 4]
        },
        waves: std::array::from_fn(|i| {
            waves.get(i).map_or_else(GpuWave::default, |w| GpuWave {
                wave: [w.direction[0], w.direction[1], w.k(), w.phase],
                size: [w.amplitude, w.horizontal, 0.0, 0.0],
            })
        }),
        floaters: std::array::from_fn(|i| {
            floaters.get(i / 2).map_or([0.0; 4], |f| {
                if i % 2 == 0 {
                    [f.position.x, f.position.y, f.position.z, f.round.max(0.0)]
                } else {
                    let (sin, cos) = f.yaw.sin_cos();
                    [f.half[0].max(0.0), f.half[1].max(0.0), cos, sin]
                }
            })
        }),
        wakes: std::array::from_fn(|i| segments.get(i / 2).map_or([0.0; 4], |s| s[i % 2])),
    }
}

/// The ocean shader: the mesh shader (for its frame bindings, shadows,
/// sky and fog), the ocean's own code, its depth binding single or
/// multisampled.
pub(crate) fn ocean_shader(multisampled: bool) -> String {
    let depth = if multisampled { "texture_depth_multisampled_2d" } else { "texture_depth_2d" };
    format!(
        "{}{}",
        crate::mesh::mesh_shader(),
        crate::shaders::OCEAN.replace("OCEAN_DEPTH_TYPE", depth)
    )
}

/// One sample count's pipelines.
struct Pipelines {
    samples: u32,
    layout: wgpu::BindGroupLayout,
    color: wgpu::RenderPipeline,
    depth: wgpu::RenderPipeline,
    /// The water seen from inside it, over the whole run: made the first
    /// time the camera dips under.
    under: Option<wgpu::RenderPipeline>,
}

/// The ocean's GPU side: made the first frame with an ocean.
pub(crate) struct OceanPass {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_count: u32,
    uniform: wgpu::Buffer,
    sampler: wgpu::Sampler,
    format: wgpu::TextureFormat,
    depth_layout: wgpu::BindGroupLayout,
    depth_group: wgpu::BindGroup,
    pipelines: Vec<Pipelines>,
    /// The run so far, under the water: its texture and view.
    grab: Option<(wgpu::Texture, wgpu::TextureView)>,
    /// Whether this frame's camera sees any of the water from below.
    under: bool,
}

fn uniform_entry() -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding: 30,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

impl OceanPass {
    pub(crate) fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> OceanPass {
        use wgpu::util::DeviceExt;
        let (vertices, indices) = grid();
        let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("ocean grid"),
            contents: bytemuck::cast_slice(&vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("ocean grid indices"),
            contents: bytemuck::cast_slice(&indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ocean uniform"),
            size: std::mem::size_of::<OceanUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("ocean sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let depth_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ocean depth layout"),
            entries: &[uniform_entry()],
        });
        let depth_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ocean depth bind group"),
            layout: &depth_layout,
            entries: &[wgpu::BindGroupEntry { binding: 30, resource: uniform.as_entire_binding() }],
        });
        OceanPass {
            vertices: vertex_buffer,
            indices: index_buffer,
            index_count: indices.len() as u32,
            uniform,
            sampler,
            format,
            depth_layout,
            depth_group,
            pipelines: Vec::new(),
            grab: None,
            under: false,
        }
    }

    /// Sets this frame's ocean, seen through `view`, over targets `size`
    /// pixels with `samples` a pixel; makes the pipelines and the copy of
    /// the world it needs.
    // Each argument is a separate thing the pass needs.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame_layout: &wgpu::BindGroupLayout,
        ocean: &Ocean,
        view: &OceanView,
        samples: u32,
        size: (u32, u32),
    ) {
        let values = uniform(ocean, view, size);
        self.under = values.under[0] > 0.5;
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&values));
        if !self.pipelines.iter().any(|p| p.samples == samples) {
            let made = self.make_pipelines(device, frame_layout, samples);
            self.pipelines.push(made);
        }
        if self.under
            && let Some(i) = self.pipelines.iter().position(|p| p.samples == samples)
            && self.pipelines[i].under.is_none()
        {
            let made = self.make_under_pipeline(device, frame_layout, samples);
            self.pipelines[i].under = Some(made);
        }
        if self.grab.as_ref().is_none_or(|(t, _)| (t.width(), t.height()) != size) {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("ocean grab"),
                size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            self.grab = Some((texture, view));
        }
    }

    /// Whether this frame's camera sees any of the water from below, so
    /// the run needs [`OceanPass::draw_under`].
    pub(crate) fn under(&self) -> bool {
        self.under
    }

    /// The copy of the run so far that the water is drawn from.
    pub(crate) fn grab(&self) -> Option<&(wgpu::Texture, wgpu::TextureView)> {
        self.grab.as_ref()
    }

    fn make_pipelines(
        &self,
        device: &wgpu::Device,
        frame_layout: &wgpu::BindGroupLayout,
        samples: u32,
    ) -> Pipelines {
        let multisampled = samples > 1;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ocean layout"),
            entries: &[
                uniform_entry(),
                wgpu::BindGroupLayoutEntry {
                    binding: 31,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 32,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 33,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ocean shader"),
            source: wgpu::ShaderSource::Wgsl(ocean_shader(multisampled).into()),
        });
        let pipeline = |group: &wgpu::BindGroupLayout, depth_only: bool| {
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("ocean pipeline layout"),
                bind_group_layouts: &[Some(frame_layout), Some(group)],
                ..Default::default()
            });
            const VERTEX: [wgpu::VertexAttribute; 1] = wgpu::vertex_attr_array![0 => Float32x3];
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(if depth_only { "ocean depth pipeline" } else { "ocean pipeline" }),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_ocean"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: 12,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &VERTEX,
                    })],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(if depth_only { "fs_ocean_depth" } else { "fs_ocean" }),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: self.format,
                        blend: None,
                        write_mask: if depth_only {
                            wgpu::ColorWrites::empty()
                        } else {
                            wgpu::ColorWrites::ALL
                        },
                    })],
                }),
                // Seen from above or below.
                primitive: wgpu::PrimitiveState {
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth32Float,
                    depth_write_enabled: Some(depth_only),
                    depth_compare: Some(wgpu::CompareFunction::Less),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState { count: samples, ..Default::default() },
                multiview_mask: None,
                cache: None,
            })
        };
        let color = pipeline(&layout, false);
        let depth = pipeline(&self.depth_layout, true);
        Pipelines { samples, layout, color, depth, under: None }
    }

    /// The pass over the whole run seen from under the water: a triangle
    /// over the screen, no depth.
    fn make_under_pipeline(
        &self,
        device: &wgpu::Device,
        frame_layout: &wgpu::BindGroupLayout,
        samples: u32,
    ) -> wgpu::RenderPipeline {
        let p = self.pipelines.iter().find(|p| p.samples == samples).expect("made first");
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("underwater shader"),
            source: wgpu::ShaderSource::Wgsl(ocean_shader(samples > 1).into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("underwater pipeline layout"),
            bind_group_layouts: &[Some(frame_layout), Some(&p.layout)],
            ..Default::default()
        });
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("underwater pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_underwater"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_underwater"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: self.format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState { count: samples, ..Default::default() },
            multiview_mask: None,
            cache: None,
        })
    }

    /// The bindings the colour pass reads: the uniform, the copy of the
    /// world and the run's depth.
    pub(crate) fn bind(
        &self,
        device: &wgpu::Device,
        samples: u32,
        depth: &wgpu::TextureView,
    ) -> Option<wgpu::BindGroup> {
        let pipelines = self.pipelines.iter().find(|p| p.samples == samples)?;
        let (_, grab) = self.grab.as_ref()?;
        Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ocean bind group"),
            layout: &pipelines.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 30, resource: self.uniform.as_entire_binding() },
                wgpu::BindGroupEntry {
                    binding: 31,
                    resource: wgpu::BindingResource::TextureView(grab),
                },
                wgpu::BindGroupEntry {
                    binding: 32,
                    resource: wgpu::BindingResource::TextureView(depth),
                },
                wgpu::BindGroupEntry {
                    binding: 33,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        }))
    }

    /// The water's colour, into a pass whose depth is read-only.
    pub(crate) fn draw_color(
        &self,
        pass: &mut wgpu::RenderPass,
        frame: &wgpu::BindGroup,
        group: &wgpu::BindGroup,
        samples: u32,
    ) {
        let Some(p) = self.pipelines.iter().find(|p| p.samples == samples) else { return };
        pass.set_pipeline(&p.color);
        pass.set_bind_group(0, frame, &[]);
        pass.set_bind_group(1, group, &[]);
        self.draw_grid(pass);
    }

    /// The water's depth only, so what's drawn after it is hidden behind it.
    pub(crate) fn draw_depth(
        &self,
        pass: &mut wgpu::RenderPass,
        frame: &wgpu::BindGroup,
        samples: u32,
    ) {
        let Some(p) = self.pipelines.iter().find(|p| p.samples == samples) else { return };
        pass.set_pipeline(&p.depth);
        pass.set_bind_group(0, frame, &[]);
        pass.set_bind_group(1, &self.depth_group, &[]);
        self.draw_grid(pass);
    }

    /// The water seen from inside it, over the whole run (from a fresh copy
    /// of it, bound in `group`).
    pub(crate) fn draw_under(
        &self,
        pass: &mut wgpu::RenderPass,
        frame: &wgpu::BindGroup,
        group: &wgpu::BindGroup,
        samples: u32,
    ) {
        let Some(p) = self.pipelines.iter().find(|p| p.samples == samples) else { return };
        let Some(under) = &p.under else { return };
        pass.set_pipeline(under);
        pass.set_bind_group(0, frame, &[]);
        pass.set_bind_group(1, group, &[]);
        pass.draw(0..3, 0..1);
    }

    fn draw_grid(&self, pass: &mut wgpu::RenderPass) {
        pass.set_vertex_buffer(0, self.vertices.slice(..));
        pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..self.index_count, 0, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn swell(steep: f32) -> OceanWave {
        let wavelength = 20.0;
        OceanWave {
            direction: [1.0, 0.0],
            wavelength,
            amplitude: 1.0,
            horizontal: steep * wavelength / std::f32::consts::TAU,
            phase: 0.0,
        }
    }

    #[test]
    fn the_uniform_matches_its_wgsl_struct() {
        use wgpu::naga;
        let source = ocean_shader(false);
        let module = naga::front::wgsl::parse_str(&source).expect("the shader parses");
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator.validate(&module).expect("the shader is valid");
        let ms = naga::front::wgsl::parse_str(&ocean_shader(true)).expect("multisampled parses");
        validator.validate(&ms).expect("the multisampled shader is valid");
        let (_, ty) = module
            .types
            .iter()
            .find(|(_, t)| t.name.as_deref() == Some("Ocean"))
            .expect("an Ocean struct");
        let naga::TypeInner::Struct { span, .. } = ty.inner else { panic!("not a struct") };
        assert_eq!(span as usize, std::mem::size_of::<OceanUniform>());
    }

    #[test]
    fn a_still_sea_is_flat_and_faces_up() {
        let (o, n) = displacement(&[], 3.0, -7.0);
        assert_eq!(o, Vec3::ZERO);
        assert!((n.y - 1.0).abs() < 1e-6);
        assert_eq!(height_at(&[], 3.0, 4.0), 0.0);
    }

    #[test]
    fn height_at_finds_the_surface_over_a_point() {
        let waves = [swell(0.45), OceanWave { direction: [0.6, 0.8], ..swell(0.3) }];
        for i in 0..60 {
            // Water at rest over g is carried to g + offset: the height
            // found over that point is the offset's.
            let (gx, gz) = (i as f32 * 0.7 - 20.0, (i % 7) as f32 * 1.3);
            let (o, _) = displacement(&waves, gx, gz);
            let h = height_at(&waves, gx + o.x, gz + o.z);
            assert!((h - o.y).abs() < 0.002, "over ({gx}, {gz}): {h} vs {}", o.y);
        }
    }

    #[test]
    fn the_grid_is_finest_near_the_middle_and_reaches_its_edge() {
        let (v, i) = grid();
        assert_eq!(i.len() % 3, 0);
        assert!(i.iter().all(|&i| (i as usize) < v.len()));
        let far = v.iter().map(|p| (p[0] * p[0] + p[1] * p[1]).sqrt()).fold(0.0, f32::max);
        assert!((far - 1.0).abs() < 1e-3, "{far}");
        let inner = v[1][2];
        let outer = v[v.len() - 1][2];
        assert!(inner < outer / 1000.0, "{inner} {outer}");
        // Short waves are faded out where the rings are far apart.
        assert_eq!(filter(&swell(0.0), 20.0), 0.0);
        assert_eq!(filter(&swell(0.0), 1.0), 1.0);
    }

    fn camera_at(y: f32, pitch_down: f32) -> (Mat4, Vec3) {
        let eye = Vec3::new(0.0, y, 0.0);
        let target = eye + Vec3::new(0.0, -pitch_down.to_radians().sin(), -1.0);
        let camera = crate::Camera3D { eye, target, near: 0.1, ..crate::Camera3D::default() };
        let vp = camera.view_projection(16.0 / 9.0);
        (vp.inverse().unwrap(), eye)
    }

    #[test]
    fn the_camera_is_underwater_when_its_near_plane_dips_under() {
        let ocean = Ocean { waves: vec![swell(0.3)], ..Ocean::default() };
        let (above, eye) = camera_at(3.0, 10.0);
        assert!(!underwater(&ocean, &above, eye), "3 units up, over 1-unit waves");
        let (below, eye) = camera_at(-3.0, -20.0);
        assert!(underwater(&ocean, &below, eye), "3 units down");
        // Its eye just over a still sea, its near plane's bottom edge under.
        let still = Ocean::default();
        let (straddling, eye) = camera_at(0.02, 0.0);
        assert!(underwater(&still, &straddling, eye), "half in, half out");
        let (dry, eye) = camera_at(0.2, 0.0);
        assert!(!underwater(&still, &dry, eye));
        // Not under a sea that stops short of it.
        let pond = Ocean { bounds: Some([10.0, 10.0, 20.0, 20.0]), ..Ocean::default() };
        let (deep, eye) = camera_at(-3.0, 0.0);
        assert!(!underwater(&pond, &deep, eye));
    }

    #[test]
    fn snells_window_shows_the_sky_inside_and_mirrors_outside() {
        let critical = (1.0 / WATER_IOR).asin().to_degrees();
        assert!((critical - SNELL_WINDOW_DEGREES).abs() < 0.05, "{critical}");
        let through = |deg: f32| snell_window(deg.to_radians().cos());
        // Straight up nearly all the sky's light gets through (2% is
        // reflected), less and less towards the window's edge, none past it.
        assert!((through(0.0) - 0.98).abs() < 0.005, "{}", through(0.0));
        let mut last = 1.0;
        for deg in [0.0, 15.0, 30.0, 40.0, 45.0, 48.0] {
            let t = through(deg);
            assert!(t > 0.0 && t <= last, "{deg}: {t}");
            last = t;
        }
        assert!(through(48.0) < through(30.0) * 0.8, "dimmer at the edge");
        for deg in [49.0, 60.0, 80.0, 90.0] {
            assert_eq!(through(deg), 0.0, "total internal reflection at {deg}");
        }
    }

    #[test]
    fn underwater_fog_fades_reds_first_and_further_off_more() {
        let ocean = Ocean::default();
        let absorb = underwater_absorption(&ocean);
        assert!(absorb.iter().all(|&a| a > 0.0));
        assert!(absorb[0] > absorb[1] * 2.0 && absorb[0] > absorb[2] * 2.0, "{absorb:?}");
        assert_eq!(underwater_transmittance(absorb, 0.0), [1.0; 3]);
        let mut last = [1.0; 3];
        for d in [1.0, 5.0, 10.0, 20.0, 40.0] {
            let t = underwater_transmittance(absorb, d);
            assert!((0..3).all(|c| t[c] < last[c]), "{d}: {t:?}");
            assert!(t[0] < t[1] && t[0] < t[2], "blue-green at {d}: {t:?}");
            last = t;
        }
        assert!(last[1] < 0.2, "40 units away is mostly water: {last:?}");
        // Clearer water sees further.
        let clear = underwater_absorption(&Ocean { clarity: 20.0, ..Ocean::default() });
        assert!(clear[1] < absorb[1]);
    }

    fn trail(x: f32, points: usize, age_step: f32) -> WakeTrail {
        WakeTrail {
            points: (0..points)
                .map(|i| WakePoint {
                    position: [x - i as f32, 0.0],
                    speed: 4.0,
                    age: i as f32 * age_step,
                })
                .collect(),
            half_width: 0.5,
        }
    }

    #[test]
    fn wakes_are_packed_nearest_first_bounded_and_old_pieces_left_out() {
        assert!(wake_segments(&[], Vec3::ZERO).is_empty());
        // A thing that hasn't moved yet has no pieces.
        assert!(wake_segments(&[trail(0.0, 1, 0.5)], Vec3::ZERO).is_empty());
        let near = trail(1.0, 4, 0.5);
        let far = trail(100.0, 4, 0.5);
        let packed = wake_segments(&[far.clone(), near], Vec3::ZERO);
        assert_eq!(packed.len(), 6);
        assert_eq!(packed[0][0], [1.0, 0.0, 0.0, 0.0], "the nearest first, newest end first");
        assert_eq!(packed[0][1], [4.0, 0.0, 0.5, 0.5]);
        // Pieces older than a wake lasts are left out.
        let old = trail(0.0, 10, WAKE_SECONDS / 4.0);
        assert_eq!(wake_segments(&[old], Vec3::ZERO).len(), 4);
        // However many there are, no more than the shader takes.
        let many: Vec<WakeTrail> = (0..40).map(|i| trail(i as f32 * 3.0, 8, 0.1)).collect();
        let packed = wake_segments(&many, Vec3::ZERO);
        assert_eq!(packed.len(), MAX_WAKE_SEGMENTS);
        assert!(packed.iter().all(|s| s[0][0] < 40.0), "the nearest kept");
    }
}

#[cfg(all(test, feature = "hooks"))]
mod gpu_tests {
    use crate::*;

    /// A frame at 640x360 drawn by `draw` over black, as sRGB bytes.
    fn render(draw: impl FnOnce(&mut Renderer)) -> Option<Vec<u8>> {
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let mut r = match pollster::block_on(Renderer::headless((VIEW_WIDTH, VIEW_HEIGHT), format))
        {
            Ok(r) => r,
            Err(e) => {
                eprintln!("No GPU adapter available ({e}): skipping an ocean test");
                return None;
            }
        };
        let scope = r.device().push_error_scope(wgpu::ErrorFilter::Validation);
        draw(&mut r);
        r.present(Color::BLACK);
        assert!(pollster::block_on(scope.pop()).is_none(), "a validation error");
        r.read_offscreen()
    }

    fn camera() -> Camera3D {
        Camera3D {
            eye: Vec3::new(0.0, 4.0, 14.0),
            target: Vec3::new(0.0, 0.0, 0.0),
            ..Default::default()
        }
    }

    fn pixel(camera: &Camera3D, p: Vec3) -> (u32, u32) {
        let ndc = camera.view_projection(VIEW_ASPECT).transform_point(p);
        let x = ((ndc.x * 0.5 + 0.5) * VIEW_WIDTH as f32) as u32;
        let y = ((0.5 - ndc.y * 0.5) * VIEW_HEIGHT as f32) as u32;
        (x.min(VIEW_WIDTH - 1), y.min(VIEW_HEIGHT - 1))
    }

    fn brightness(f: &[u8], (x, y): (u32, u32)) -> f32 {
        let mut sum = 0.0;
        for dy in -6i32..=6 {
            for dx in -6i32..=6 {
                let (px, py) = ((x as i32 + dx) as u32, (y as i32 + dy) as u32);
                let i = ((py * VIEW_WIDTH + px) * 4) as usize;
                sum += f32::from(f[i]) + f32::from(f[i + 1]) + f32::from(f[i + 2]);
            }
        }
        sum / (169.0 * 3.0)
    }

    fn sea() -> Ocean {
        let wave = |direction: [f32; 2], wavelength: f32, amplitude: f32, phase: f32| OceanWave {
            direction,
            wavelength,
            amplitude,
            horizontal: amplitude * 0.8,
            phase,
        };
        Ocean {
            waves: vec![wave([1.0, 0.0], 16.0, 0.3, 0.0), wave([0.6, 0.8], 7.0, 0.12, 1.0)],
            seconds: 2.0,
            ..Ocean::default()
        }
    }

    /// The sea at night, under no sun, with `lights`.
    fn night(r: &mut Renderer, lights: &[PointLight3D], detail: OceanDetail) {
        r.set_sun(Sun { intensity: 0.0, ambient: Color::rgb8(4, 6, 10), ..Sun::default() });
        r.set_camera3d(&camera());
        for l in lights {
            r.light3d(l);
        }
        r.ocean_detailed(sea(), detail);
    }

    fn lantern(at: Vec3) -> PointLight3D {
        PointLight3D {
            position: at,
            color: Color::rgb8(255, 190, 120),
            intensity: 12.0,
            range: 9.0,
            spot: None,
            shadows: false,
        }
    }

    #[test]
    fn point_and_spot_lights_light_the_water() {
        let cam = camera();
        let Some(dark) = render(|r| night(r, &[], OceanDetail::default())) else { return };
        let plain = render(|r| {
            r.set_sun(Sun { intensity: 0.0, ambient: Color::rgb8(4, 6, 10), ..Sun::default() });
            r.set_camera3d(&cam);
            r.ocean(sea());
        })
        .unwrap();
        assert!(plain == dark, "plain foam is the default detail");
        let lit = render(|r| night(r, &[lantern(Vec3::new(-3.0, 1.5, 2.0))], Default::default()))
            .unwrap();
        let under = pixel(&cam, Vec3::new(-3.0, 0.0, 2.0));
        let away = pixel(&cam, Vec3::new(6.0, 0.0, -6.0));
        let (bd, bl) = (brightness(&dark, under), brightness(&lit, under));
        assert!(bl > bd + 20.0, "a lantern lights the water under it: {bl} vs {bd}");
        assert!(
            (brightness(&lit, away) - brightness(&dark, away)).abs() < 3.0,
            "and not beyond its range"
        );
        // A spot shining down on the water at an angle: its pool of light,
        // not the water outside its cone.
        let spot = PointLight3D {
            position: Vec3::new(3.0, 4.0, 0.0),
            color: Color::WHITE,
            intensity: 30.0,
            range: 12.0,
            spot: Some(Spot { direction: -Vec3::Y, inner_angle: 0.25, outer_angle: 0.4 }),
            shadows: true,
        };
        let spotlit = render(|r| night(r, &[spot], Default::default())).unwrap();
        let pool = pixel(&cam, Vec3::new(3.0, 0.0, 0.0));
        let outside = pixel(&cam, Vec3::new(-3.0, 0.0, 0.0));
        let (sp, so) = (brightness(&spotlit, pool), brightness(&spotlit, outside));
        assert!(sp > brightness(&dark, pool) + 20.0, "the spot's pool: {sp}");
        assert!(so < brightness(&dark, outside) + 4.0, "outside its cone: {so}");
    }

    #[test]
    fn detailed_foam_changes_only_the_foam() {
        let Some(plain) = render(|r| night(r, &[], OceanDetail::default())) else { return };
        let detailed = render(|r| night(r, &[], OceanDetail { foam: true, wind: 8.0 })).unwrap();
        assert!(plain != detailed, "the foam is drawn differently");
    }
}
