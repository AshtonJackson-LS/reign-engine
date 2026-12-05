//! Volumetric clouds, like HDRP's Volumetric Clouds or Horizon Zero
//! Dawn's: a layer of cloud between [`crate::Clouds::height`] and
//! `height + thickness`, raymarched from the camera through the sky.
//!
//! - *Shapes* come from three small tiling noise textures baked once a
//!   process on the CPU ([`baked`]), deterministically: a 2D *weather* map
//!   (where clouds are, and a little variation in their type), a 128³
//!   Perlin-Worley *shape* and a 32³ Worley *detail* that erodes its edges:
//!   wisps underneath, billows above. Coverage cuts the weather map
//!   ([`weather_coverage`]); [`crate::Clouds::cloud_type`] picks how they
//!   fill the layer's height, from flat stratus sheets to tall cumulus.
//!   The layer curves down to the horizon like a planet's.
//! - *Light*: Beer-Lambert through the cloud towards the sun (or the moon:
//!   whatever the frame's light is) in six growing steps, a two-lobed
//!   Henyey-Greenstein phase for silver linings and a dark core, a few
//!   octaves of multiple scattering, a "powder" darkening of edges facing
//!   away from the light, and ambient light from the environment: the sky
//!   above, the ground and horizon below. A day-night sky's sunset glow
//!   lights their undersides.
//! - *Cost*: marched at half the world target across and down (a quarter
//!   of the pixels), 24 to 96 steps a ray (fewer looking up, more along
//!   the horizon), each step jittered per pixel by interleaved gradient
//!   noise. Empty weather skips the 3D noise; a step with cloud reads the
//!   erosion and the light march; a ray stops once nothing more shows
//!   through. The noise is read at a mip level that suits how far away it
//!   is, and the detail fades out far off.
//! - *Depth*: each ray stops at the frame-wide depth (from depth of
//!   field's pass, kept for clouds too), so mountains hide clouds behind
//!   them, and the result is laid over the world by the same depth-aware
//!   upsample as volumetric fog (`fs_composite` in `VOLUMETRIC_RESOLVE`).
//! - Far clouds fade into the sky behind them, and into height fog.
//!
//! The ground's cloud shadows, reflection probes' skies and the ocean's
//! reflections read the same weather and shape at one height in the layer
//! (`vc_flat` in the `MESH` shader), so they match the marched clouds
//! without marching.

use std::sync::OnceLock;

/// The shape noise's size in texels, each way.
pub const SHAPE_SIZE: u32 = 128;
/// The detail noise's size in texels, each way.
pub const DETAIL_SIZE: u32 = 32;
/// The weather map's size in texels, each way.
pub const WEATHER_SIZE: u32 = 256;
/// World target pixels to a marched pixel, across and down.
pub const DIVISOR: u32 = 2;

/// How many of a cloud's `scale` one tile of each texture covers: the
/// `VC_*_TILE` constants in the `MESH` shader.
pub const WEATHER_TILE: f32 = 12.0;
pub const SHAPE_TILE: f32 = 3.0;
pub const DETAIL_TILE: f32 = 0.25;

const SCATTER_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;

/// How much of the sky at a weather-map value `n` (0..1) is covered for a
/// layer's `coverage` (0..1): none at all at 0, a ramp that moves through
/// the map's values, nearly all of it at 1. `vc_coverage` in the `MESH`
/// shader, which must match.
pub fn weather_coverage(n: f32, coverage: f32) -> f32 {
    let low = 1.05 - coverage.clamp(0.0, 1.0) * 1.15;
    smoothstep(low, low + 0.25, n)
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// An integer hash (lowbias32 over a mix of the inputs).
fn hash(x: i32, y: i32, z: i32, seed: u32) -> u32 {
    let mut h = (x as u32).wrapping_mul(0x8da6_b343)
        ^ (y as u32).wrapping_mul(0xd816_3841)
        ^ (z as u32).wrapping_mul(0xcb1a_b31f)
        ^ seed.wrapping_mul(0x1656_67b1);
    h ^= h >> 16;
    h = h.wrapping_mul(0x7feb_352d);
    h ^= h >> 15;
    h = h.wrapping_mul(0x846c_a68b);
    h ^ (h >> 16)
}

fn unit(h: u32) -> f32 {
    (h >> 8) as f32 * (1.0 / 16_777_216.0)
}

const GRADIENTS: [[f32; 3]; 12] = [
    [1.0, 1.0, 0.0],
    [-1.0, 1.0, 0.0],
    [1.0, -1.0, 0.0],
    [-1.0, -1.0, 0.0],
    [1.0, 0.0, 1.0],
    [-1.0, 0.0, 1.0],
    [1.0, 0.0, -1.0],
    [-1.0, 0.0, -1.0],
    [0.0, 1.0, 1.0],
    [0.0, -1.0, 1.0],
    [0.0, 1.0, -1.0],
    [0.0, -1.0, -1.0],
];

/// Gradient (Perlin) noise at `p` in lattice cells, repeating every
/// `period` cells each way; about -1..1.
fn perlin(p: [f32; 3], period: i32, seed: u32) -> f32 {
    let cell = p.map(f32::floor);
    let f = [p[0] - cell[0], p[1] - cell[1], p[2] - cell[2]];
    let i = cell.map(|c| c as i32);
    let fade = |t: f32| t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
    let u = f.map(fade);
    let corner = |dx: i32, dy: i32, dz: i32| {
        let h = hash(
            (i[0] + dx).rem_euclid(period),
            (i[1] + dy).rem_euclid(period),
            (i[2] + dz).rem_euclid(period),
            seed,
        );
        let g = GRADIENTS[(h % 12) as usize];
        g[0] * (f[0] - dx as f32) + g[1] * (f[1] - dy as f32) + g[2] * (f[2] - dz as f32)
    };
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let x00 = lerp(corner(0, 0, 0), corner(1, 0, 0), u[0]);
    let x10 = lerp(corner(0, 1, 0), corner(1, 1, 0), u[0]);
    let x01 = lerp(corner(0, 0, 1), corner(1, 0, 1), u[0]);
    let x11 = lerp(corner(0, 1, 1), corner(1, 1, 1), u[0]);
    lerp(lerp(x00, x10, u[1]), lerp(x01, x11, u[1]), u[2])
}

/// `octaves` of Perlin noise at `p` (0..1 a tile), the first `period`
/// cells a tile, each twice as fine and half as strong; about -1..1.
fn perlin_fbm(p: [f32; 3], period: i32, octaves: u32, seed: u32) -> f32 {
    let (mut sum, mut amplitude, mut total) = (0.0, 1.0, 0.0);
    for o in 0..octaves {
        let cells = period << o;
        let q = p.map(|v| v * cells as f32);
        sum += perlin(q, cells, seed.wrapping_add(o)) * amplitude;
        total += amplitude;
        amplitude *= 0.5;
    }
    sum / total
}

/// Worley (cellular) noise at `p` (0..1 a tile) with `cells` cells a tile
/// each way: 1 at a scattered point in each cell, falling to 0 a cell
/// away. Repeats every tile.
fn worley(p: [f32; 3], cells: i32, seed: u32) -> f32 {
    let q = p.map(|v| v * cells as f32);
    let cell = q.map(|v| v.floor() as i32);
    let mut nearest = f32::MAX;
    for dz in -1..=1 {
        for dy in -1..=1 {
            for dx in -1..=1 {
                let c = [cell[0] + dx, cell[1] + dy, cell[2] + dz];
                let h = hash(
                    c[0].rem_euclid(cells),
                    c[1].rem_euclid(cells),
                    c[2].rem_euclid(cells),
                    seed,
                );
                let point = [
                    c[0] as f32 + unit(h),
                    c[1] as f32 + unit(hash(h as i32, 1, 0, seed)),
                    c[2] as f32 + unit(hash(h as i32, 2, 0, seed)),
                ];
                let d = [point[0] - q[0], point[1] - q[1], point[2] - q[2]];
                nearest = nearest.min(d[0] * d[0] + d[1] * d[1] + d[2] * d[2]);
            }
        }
    }
    1.0 - nearest.sqrt().min(1.0)
}

/// Three octaves of Worley noise from `cells`, weighted as Horizon Zero
/// Dawn's.
fn worley_fbm(p: [f32; 3], cells: i32, seed: u32) -> f32 {
    worley(p, cells, seed) * 0.625
        + worley(p, cells * 2, seed + 1) * 0.25
        + worley(p, cells * 4, seed + 2) * 0.125
}

/// The shape noise at `p` (0..1 a tile, repeating): Perlin noise dilated
/// by Worley noise into rounded heaps, eaten into by finer Worley noise.
/// Not yet stretched to 0..1 (the bake does that).
pub fn shape_value(p: [f32; 3]) -> f32 {
    let perlin = perlin_fbm(p, 4, 3, 11) * 0.5 + 0.5;
    let w4 = worley(p, 4, 21);
    let w8 = worley(p, 8, 22);
    let w16 = worley(p, 16, 23);
    let w32 = worley(p, 32, 24);
    let cells = w4 * 0.625 + w8 * 0.25 + w16 * 0.125;
    // Perlin-Worley: Perlin noise lifted to the cells' heaps.
    let perlin_worley = cells + perlin.clamp(0.0, 1.0) * (1.0 - cells);
    let finer = w8 * 0.625 + w16 * 0.25 + w32 * 0.125;
    (perlin_worley - (finer - 1.0)) / (2.0 - finer)
}

/// The detail noise at `p` (0..1 a tile, repeating).
pub fn detail_value(p: [f32; 3]) -> f32 {
    worley_fbm(p, 2, 31)
}

/// The weather map at `p` (0..1 a tile, repeating; z is ignored): where
/// clouds gather (broad Perlin noise with Worley clumps) and how their
/// type varies.
pub fn weather_value(p: [f32; 2]) -> [f32; 2] {
    let q = [p[0], p[1], 0.5];
    let broad = perlin_fbm(q, 4, 5, 41) * 0.5 + 0.5;
    let clumps = worley_fbm(q, 6, 42);
    let kind = perlin_fbm(q, 2, 2, 43) * 0.5 + 0.5;
    [broad * 0.6 + clumps * 0.4, kind]
}

/// Fills `values` (`slices` equal slices) with `f(slice, slice's values)`
/// across the machine's cores.
fn fill(values: &mut [f32], slices: usize, f: impl Fn(usize, &mut [f32]) + Sync) {
    let per = values.len() / slices;
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(slices);
    let chunk = slices.div_ceil(threads) * per;
    std::thread::scope(|scope| {
        for (c, part) in values.chunks_mut(chunk).enumerate() {
            let f = &f;
            scope.spawn(move || {
                for (s, slice) in part.chunks_mut(per).enumerate() {
                    f(c * chunk / per + s, slice);
                }
            });
        }
    });
}

/// Stretches `values` to fill 0..1 and makes them bytes.
fn to_bytes(values: &[f32]) -> Vec<u8> {
    let (low, high) = values.iter().fold((f32::MAX, f32::MIN), |(l, h), &v| (l.min(v), h.max(v)));
    let range = (high - low).max(1e-6);
    values.iter().map(|&v| (((v - low) / range) * 255.0).round() as u8).collect()
}

/// A cube's mip levels, each the average of the eight texels under it
/// (which tiles, as the cube does).
fn mips_3d(level0: Vec<u8>, size: u32) -> Vec<Vec<u8>> {
    let mut levels = vec![level0];
    let mut n = size as usize;
    while n > 1 {
        let half = n / 2;
        let above = levels.last().expect("level 0");
        let mut next = vec![0u8; half * half * half];
        for z in 0..half {
            for y in 0..half {
                for x in 0..half {
                    let mut sum = 0u32;
                    for (dx, dy, dz) in (0..8).map(|i| (i & 1, (i >> 1) & 1, i >> 2)) {
                        let (sx, sy, sz) = (x * 2 + dx, y * 2 + dy, z * 2 + dz);
                        sum += u32::from(above[(sz * n + sy) * n + sx]);
                    }
                    next[(z * half + y) * half + x] = ((sum + 4) / 8) as u8;
                }
            }
        }
        levels.push(next);
        n = half;
    }
    levels
}

/// The baked noise: each 3D texture's mip levels (one byte a texel), and
/// the weather map's two bytes a texel.
pub struct Baked {
    pub shape: Vec<Vec<u8>>,
    pub detail: Vec<Vec<u8>>,
    pub weather: Vec<u8>,
}

fn bake_cube(size: u32, value: fn([f32; 3]) -> f32) -> Vec<Vec<u8>> {
    let n = size as usize;
    let mut values = vec![0.0f32; n * n * n];
    fill(&mut values, n, |z, slice| {
        for y in 0..n {
            for x in 0..n {
                let p = [x, y, z].map(|v| (v as f32 + 0.5) / size as f32);
                slice[y * n + x] = value(p);
            }
        }
    });
    mips_3d(to_bytes(&values), size)
}

/// Bakes the noise (about a second's work spread over the cores).
pub fn bake() -> Baked {
    let n = WEATHER_SIZE as usize;
    let mut values = vec![0.0f32; n * n * 2];
    fill(&mut values, n, |y, row| {
        for x in 0..n {
            let p = [x, y].map(|v| (v as f32 + 0.5) / WEATHER_SIZE as f32);
            let [a, b] = weather_value(p);
            row[x * 2] = a;
            row[x * 2 + 1] = b;
        }
    });
    let (coverage, kind): (Vec<f32>, Vec<f32>) =
        values.chunks(2).map(|pair| (pair[0], pair[1])).unzip();
    let weather =
        to_bytes(&coverage).into_iter().zip(to_bytes(&kind)).flat_map(|(a, b)| [a, b]).collect();
    Baked {
        shape: bake_cube(SHAPE_SIZE, shape_value),
        detail: bake_cube(DETAIL_SIZE, detail_value),
        weather,
    }
}

/// The noise, baked the first time it's wanted in this process.
pub fn baked() -> &'static Baked {
    static BAKED: OnceLock<Baked> = OnceLock::new();
    BAKED.get_or_init(bake)
}

/// The noise textures on the GPU, bound in the mesh pass's frame group.
pub(crate) struct CloudNoise {
    pub weather: wgpu::TextureView,
    pub shape: wgpu::TextureView,
    pub detail: wgpu::TextureView,
}

fn texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    dimension: wgpu::TextureDimension,
    size: u32,
    format: wgpu::TextureFormat,
    levels: &[Vec<u8>],
) -> wgpu::TextureView {
    let depth = if dimension == wgpu::TextureDimension::D3 { size } else { 1 };
    let texel = format.block_copy_size(None).unwrap_or(1);
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: depth },
        mip_level_count: levels.len() as u32,
        sample_count: 1,
        dimension,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (level, data) in levels.iter().enumerate() {
        let n = (size >> level).max(1);
        let layers = if dimension == wgpu::TextureDimension::D3 { n } else { 1 };
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: level as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(n * texel),
                rows_per_image: Some(n),
            },
            wgpu::Extent3d { width: n, height: n, depth_or_array_layers: layers },
        );
    }
    texture.create_view(&wgpu::TextureViewDescriptor::default())
}

impl CloudNoise {
    /// The baked noise, uploaded.
    pub(crate) fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> CloudNoise {
        let b = baked();
        let d3 = wgpu::TextureDimension::D3;
        let r8 = wgpu::TextureFormat::R8Unorm;
        CloudNoise {
            weather: texture(
                device,
                queue,
                "cloud weather",
                wgpu::TextureDimension::D2,
                WEATHER_SIZE,
                wgpu::TextureFormat::Rg8Unorm,
                std::slice::from_ref(&b.weather),
            ),
            shape: texture(device, queue, "cloud shape", d3, SHAPE_SIZE, r8, &b.shape),
            detail: texture(device, queue, "cloud detail", d3, DETAIL_SIZE, r8, &b.detail),
        }
    }

    /// One-texel stand-ins, bound until clouds are first wanted.
    pub(crate) fn stand_in(device: &wgpu::Device, queue: &wgpu::Queue) -> CloudNoise {
        let d3 = wgpu::TextureDimension::D3;
        let r8 = wgpu::TextureFormat::R8Unorm;
        let one = |dimension, format, data: Vec<u8>| {
            texture(device, queue, "cloud stand-in", dimension, 1, format, &[data])
        };
        CloudNoise {
            weather: one(wgpu::TextureDimension::D2, wgpu::TextureFormat::Rg8Unorm, vec![0, 0]),
            shape: one(d3, r8, vec![0]),
            detail: one(d3, r8, vec![0]),
        }
    }
}

/// The march's own uniform (`VcPass` in the `CLOUDS` shader).
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniform {
    /// The depth sky pixels are cleared to, the divisor, unused.
    info: [f32; 4],
}

struct Targets {
    full: (u32, u32),
    /// Light (rgb) and how much shows through (a).
    scatter: wgpu::TextureView,
    /// The frame's depth at each marched pixel.
    depth: wgpu::TextureView,
    /// Reads them for the composite.
    reads: wgpu::BindGroup,
}

/// The march's shader: the `MESH` shader (its frame, noise and cloud
/// functions), the `WIND` code, then the march.
pub(crate) fn march_source() -> String {
    format!("{}{}", crate::mesh::mesh_shader(), crate::shaders::CLOUDS)
}

fn texture_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

/// The clouds' march and composite, made the first frame they're drawn.
pub(crate) struct CloudPass {
    march_layout: wgpu::BindGroupLayout,
    march: wgpu::RenderPipeline,
    texture_layout: wgpu::BindGroupLayout,
    composite: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    targets: Option<Targets>,
}

impl CloudPass {
    /// `frame_layout` is the mesh pass's frame bindings', read as group 0.
    pub(crate) fn new(device: &wgpu::Device, frame_layout: &wgpu::BindGroupLayout) -> CloudPass {
        let march_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("cloud march layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                texture_entry(1),
            ],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("cloud march shader"),
            source: wgpu::ShaderSource::Wgsl(march_source().into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("cloud march pipeline layout"),
            bind_group_layouts: &[Some(frame_layout), Some(&march_layout)],
            ..Default::default()
        });
        let march = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("cloud march pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_clouds"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_clouds"),
                compilation_options: Default::default(),
                targets: &[
                    Some(crate::ssao::plain_target(SCATTER_FORMAT)),
                    Some(crate::ssao::plain_target(DEPTH_FORMAT)),
                ],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let texture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("cloud composite layout"),
            entries: &[texture_entry(0), texture_entry(1), texture_entry(2)],
        });
        // Volumetric fog's depth-aware upsample, blended the same way: the
        // world times how much shows through, plus the clouds' light.
        let resolve = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("cloud composite shader"),
            source: wgpu::ShaderSource::Wgsl(crate::shaders::VOLUMETRIC_RESOLVE.into()),
        });
        let over = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::SrcAlpha,
            operation: wgpu::BlendOperation::Add,
        };
        let keep = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::Zero,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let composite = crate::ssao::fullscreen_pipeline(
            device,
            "cloud composite pipeline",
            &texture_layout,
            &resolve,
            "fs_composite",
            wgpu::ColorTargetState {
                format: crate::post::HDR_FORMAT,
                blend: Some(wgpu::BlendState { color: over, alpha: keep }),
                write_mask: wgpu::ColorWrites::ALL,
            },
            None,
            1,
        );
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("cloud uniform"),
            size: std::mem::size_of::<Uniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        CloudPass { march_layout, march, texture_layout, composite, uniform, targets: None }
    }

    fn make_targets(
        &self,
        device: &wgpu::Device,
        full: (u32, u32),
        depth: &wgpu::TextureView,
    ) -> Targets {
        let (width, height) = (full.0.div_ceil(DIVISOR), full.1.div_ceil(DIVISOR));
        let texture = |label, format| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        let scatter = texture("cloud scatter", SCATTER_FORMAT);
        let low = texture("cloud depth", DEPTH_FORMAT);
        let reads = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("cloud composite bind group"),
            layout: &self.texture_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&scatter),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&low),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(depth),
                },
            ],
        });
        Targets { full, scatter, depth: low, reads }
    }

    /// Marches the frame's clouds (seen as its sky is) and lays them over
    /// `world` (`size` pixels), stopping at the frame's `depth`, whose sky
    /// is cleared to `background`. `frame` is the mesh pass's frame
    /// bindings.
    // Each argument is a separate thing the pass needs.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        frame: &wgpu::BindGroup,
        depth: &wgpu::TextureView,
        world: &wgpu::TextureView,
        size: (u32, u32),
        background: f32,
    ) {
        // The depth view is remade with the world target, so the bind
        // group is remade with it.
        if self.targets.as_ref().is_none_or(|t| t.full != size) {
            self.targets = Some(self.make_targets(device, size, depth));
        } else if let Some(t) = &mut self.targets {
            t.reads = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("cloud composite bind group"),
                layout: &self.texture_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&t.scatter),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&t.depth),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(depth),
                    },
                ],
            });
        }
        let Some(t) = &self.targets else { return };
        let uniform = Uniform { info: [background, DIVISOR as f32, 0.0, 0.0] };
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
        let march_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("cloud march bind group"),
            layout: &self.march_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.uniform.as_entire_binding() },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(depth),
                },
            ],
        });
        {
            let clear = wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color { r: 0.0, g: 0.0, b: 0.0, a: 1.0 }),
                store: wgpu::StoreOp::Store,
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("cloud march"),
                color_attachments: &[
                    Some(wgpu::RenderPassColorAttachment {
                        view: &t.scatter,
                        depth_slice: None,
                        resolve_target: None,
                        ops: clear,
                    }),
                    Some(wgpu::RenderPassColorAttachment {
                        view: &t.depth,
                        depth_slice: None,
                        resolve_target: None,
                        ops: clear,
                    }),
                ],
                depth_stencil_attachment: None,
                timestamp_writes: crate::timing::render("cloud march"),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.march);
            pass.set_bind_group(0, frame, &[]);
            pass.set_bind_group(1, &march_group, &[]);
            pass.draw(0..3, 0..1);
        }
        let mut pass = crate::begin_pass_linear(encoder, world, None, "cloud composite");
        pass.set_pipeline(&self.composite);
        pass.set_bind_group(0, &t.reads, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod maths_tests {
    use super::*;

    #[test]
    fn no_coverage_is_no_cloud_and_more_covers_more() {
        for i in 0..=100 {
            let n = i as f32 / 100.0;
            assert_eq!(weather_coverage(n, 0.0), 0.0, "coverage 0 at {n}");
            assert!(weather_coverage(n, 0.3) <= weather_coverage(n, 0.6) + 1e-6);
            assert!(weather_coverage(n, 0.6) <= weather_coverage(n, 0.9) + 1e-6);
        }
        assert!(weather_coverage(0.2, 1.0) > 0.99, "overcast covers nearly everything");
    }

    #[test]
    fn the_noise_repeats_every_tile() {
        for p in [[0.3, 0.2, 0.1], [0.97, 0.01, 0.55], [0.5, 0.5, 0.5]] {
            let s = shape_value(p);
            let d = detail_value(p);
            for shift in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 1.0, -1.0]] {
                let q = [p[0] + shift[0], p[1] + shift[1], p[2] + shift[2]];
                assert!((shape_value(q) - s).abs() < 1e-4, "shape at {p:?} + {shift:?}");
                assert!((detail_value(q) - d).abs() < 1e-4, "detail at {p:?} + {shift:?}");
            }
            let w = weather_value([p[0], p[1]]);
            let moved = weather_value([p[0] + 1.0, p[1] - 1.0]);
            assert!((w[0] - moved[0]).abs() < 1e-4 && (w[1] - moved[1]).abs() < 1e-4);
        }
    }

    #[test]
    fn the_bake_is_deterministic_tiles_seamlessly_and_spans_its_range() {
        let start = std::time::Instant::now();
        let a = bake();
        eprintln!("baked the cloud noise in {:?}", start.elapsed());
        let b = bake();
        assert!(a.shape == b.shape && a.detail == b.detail && a.weather == b.weather);
        assert_eq!(a.shape.len(), 8, "128 down to 1");
        assert_eq!(a.shape[0].len(), (SHAPE_SIZE * SHAPE_SIZE * SHAPE_SIZE) as usize);
        assert_eq!(a.detail[0].len(), (DETAIL_SIZE * DETAIL_SIZE * DETAIL_SIZE) as usize);
        assert_eq!(a.weather.len(), (WEATHER_SIZE * WEATHER_SIZE * 2) as usize);
        // Across the seam the noise steps no more than between neighbours
        // inside it.
        let n = SHAPE_SIZE as usize;
        let at = |x: usize, y: usize, z: usize| i32::from(a.shape[0][(z * n + y) * n + x]);
        let (mut inside, mut seam) = (0, 0);
        for z in 0..n {
            for y in 0..n {
                inside = inside.max((at(n / 2, y, z) - at(n / 2 - 1, y, z)).abs());
                seam = seam.max((at(0, y, z) - at(n - 1, y, z)).abs());
                seam = seam.max((at(y, 0, z) - at(y, n - 1, z)).abs());
                seam = seam.max((at(y, z, 0) - at(y, z, n - 1)).abs());
            }
        }
        assert!(seam <= inside + 4, "seam {seam}, inside {inside}");
        let (low, high) = a.shape[0].iter().fold((255, 0), |(l, h), &v| (v.min(l), v.max(h)));
        assert!(low == 0 && high == 255);
        let mean = a.shape[0].iter().map(|&v| f64::from(v)).sum::<f64>() / a.shape[0].len() as f64;
        assert!(mean > 60.0 && mean < 200.0, "mean {mean}");
    }

    #[test]
    fn the_shader_is_valid_and_its_uniform_matches() {
        use wgpu::naga;
        let source = march_source();
        let module = naga::front::wgsl::parse_str(&source).expect("the cloud shader parses");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("the cloud shader is valid");
        let span = module
            .types
            .iter()
            .find_map(|(_, t)| match (&t.name, &t.inner) {
                (Some(name), naga::TypeInner::Struct { span, .. }) if name == "VcPass" => {
                    Some(*span)
                }
                _ => None,
            })
            .expect("a VcPass struct");
        assert_eq!(span as usize, std::mem::size_of::<Uniform>());
        // The shader's tiles and coverage match these.
        for constant in [
            format!("const VC_WEATHER_TILE: f32 = {WEATHER_TILE:?};"),
            format!("const VC_SHAPE_TILE: f32 = {SHAPE_TILE:?};"),
            format!("const VC_DETAIL_TILE: f32 = {DETAIL_TILE:?};"),
        ] {
            assert!(source.contains(&constant), "{constant}");
        }
    }
}

#[cfg(all(test, feature = "hooks"))]
mod tests {
    use crate::*;

    /// A frame at 640x360 drawn by `draw` over black, as sRGB bytes.
    fn render(draw: impl FnOnce(&mut Renderer)) -> Option<Vec<u8>> {
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let mut r = match pollster::block_on(Renderer::headless((VIEW_WIDTH, VIEW_HEIGHT), format))
        {
            Ok(r) => r,
            Err(e) => {
                eprintln!("No GPU adapter available ({e}): skipping a clouds test");
                return None;
            }
        };
        let scope = r.device().push_error_scope(wgpu::ErrorFilter::Validation);
        draw(&mut r);
        r.present(Color::BLACK);
        assert!(pollster::block_on(scope.pop()).is_none(), "a validation error");
        r.read_offscreen()
    }

    /// Looking up and out over the layer.
    fn camera() -> Camera3D {
        Camera3D {
            eye: Vec3::new(0.0, 10.0, 0.0),
            target: Vec3::new(0.0, 60.0, -100.0),
            far: 3000.0,
            ..Default::default()
        }
    }

    fn layer(coverage: f32) -> Clouds {
        Clouds { coverage, height: 120.0, scale: 90.0, ..Clouds::default() }
    }

    /// A sky lit as a day-night cycle lights it at sunset: a warm horizon,
    /// the sun's glow, a low orange sun ahead.
    fn sunset(clouds: Option<Clouds>) -> Environment {
        Environment {
            sky: Color::rgb8(110, 100, 150),
            horizon: Color::rgb8(240, 150, 90),
            ground: Color::rgb8(60, 45, 40),
            clouds,
            celestial: Some(Celestial {
                sun: Vec3::new(0.0, 0.08, -1.0).normalize(),
                glow: Color::rgb8(255, 140, 60),
                glow_strength: 1.0,
                ..Celestial::default()
            }),
            ..Environment::default()
        }
    }

    /// The sky (with `clouds`) lit by `sun`, and, with `wall`, a dark slab
    /// across the left half of the view, nearer than the clouds.
    fn sky(r: &mut Renderer, clouds: Option<Clouds>, sun: Sun, wall: bool) {
        r.set_environment(Some(Environment { clouds, ..Environment::default() }));
        r.set_sun(sun);
        r.set_camera3d(&camera());
        r.sky();
        if wall {
            let slab = r.load_mesh(&MeshData::cube(1.0));
            let m = r.create_material(&MeshMaterial::default());
            let place = Mat4::translation(Vec3::new(-40.0, 40.0, -60.0))
                * Mat4::scale(Vec3::new(60.0, 200.0, 2.0));
            r.draw_mesh(slab, m, &place, Color::rgb8(40, 40, 40));
        }
    }

    fn changed(a: &[u8], b: &[u8], columns: std::ops::Range<u32>) -> usize {
        let mut n = 0;
        for y in 0..VIEW_HEIGHT {
            for x in columns.clone() {
                let i = ((y * VIEW_WIDTH + x) * 4) as usize;
                n += usize::from(a[i..i + 3] != b[i..i + 3]);
            }
        }
        n
    }

    #[test]
    fn clouds_cover_the_sky_by_their_coverage_and_none_change_nothing() {
        let Some(clear) = render(|r| sky(r, None, Sun::default(), false)) else { return };
        let none = render(|r| sky(r, Some(layer(0.0)), Sun::default(), false)).unwrap();
        assert!(none == clear, "no coverage leaves the frame exactly as it was");
        let all = 0..VIEW_WIDTH;
        let pixels = (VIEW_WIDTH * VIEW_HEIGHT) as usize;
        let few = render(|r| sky(r, Some(layer(0.3)), Sun::default(), false)).unwrap();
        let many = render(|r| sky(r, Some(layer(0.8)), Sun::default(), false)).unwrap();
        let (f, m) = (changed(&clear, &few, all.clone()), changed(&clear, &many, all));
        assert!(f * 20 > pixels, "some sky is clouded at 0.3: {f} of {pixels}");
        assert!(m > f + pixels / 10, "more at 0.8: {m} vs {f}");
    }

    #[test]
    fn something_in_front_hides_the_clouds_behind_it() {
        // Without shadows, so only the clouds themselves could change it.
        let shadowless = Clouds { shadows: 0.0, ..layer(0.8) };
        let Some(clear) = render(|r| sky(r, None, Sun::default(), true)) else { return };
        let cloudy = render(|r| sky(r, Some(shadowless), Sun::default(), true)).unwrap();
        // Where the wall is (dark, and away from its edge, where the
        // upsample may mix) nothing changes; the open sky is clouded.
        let at = |f: &[u8], x: u32, y: u32| {
            let i = ((y * VIEW_WIDTH + x) * 4) as usize;
            [f[i], f[i + 1], f[i + 2]]
        };
        let dark = |x: u32, y: u32| at(&clear, x, y).iter().all(|&c| c < 90);
        let (mut wall, mut hidden) = (0, 0);
        for y in 4..VIEW_HEIGHT - 4 {
            for x in 4..VIEW_WIDTH - 4 {
                if (0..9).all(|k| dark(x + k % 3 * 4 - 4, y + k / 3 * 4 - 4)) {
                    wall += 1;
                    hidden += usize::from(at(&clear, x, y) == at(&cloudy, x, y));
                }
            }
        }
        assert!(wall > 20_000, "the wall is in view: {wall}");
        assert_eq!(hidden, wall, "clouds drawn over the wall");
        let open = changed(&clear, &cloudy, 400..VIEW_WIDTH);
        assert!(open > (VIEW_HEIGHT * 120) as usize, "the open sky is clouded: {open}");
    }

    /// The clouds' mean colour: the pixels that differ from the clear sky.
    fn cloud_colour(clear: &[u8], cloudy: &[u8]) -> [f32; 3] {
        let mut sum = [0.0f32; 3];
        let mut n = 0.0f32;
        for (a, b) in clear.chunks(4).zip(cloudy.chunks(4)) {
            if a[..3] != b[..3] {
                for c in 0..3 {
                    sum[c] += f32::from(b[c]);
                }
                n += 1.0;
            }
        }
        sum.map(|s| s / n.max(1.0))
    }

    #[test]
    fn they_glow_warm_at_sunset() {
        let noon = Sun { direction: Vec3::new(-0.2, -1.0, 0.3), ..Sun::default() };
        let low = Sun {
            direction: Vec3::new(0.0, -0.08, 1.0),
            color: Color::rgb8(255, 150, 80),
            intensity: 1.5,
            ambient: Color::rgb8(90, 60, 50),
            ..Sun::default()
        };
        let evening = |r: &mut Renderer, clouds| {
            sky(r, None, low, false);
            r.set_environment(Some(sunset(clouds)));
        };
        let Some(clear_noon) = render(|r| sky(r, None, noon, false)) else { return };
        let noon_clouds = render(|r| sky(r, Some(layer(0.6)), noon, false)).unwrap();
        let clear_evening = render(|r| evening(r, None)).unwrap();
        let evening_clouds = render(|r| evening(r, Some(layer(0.6)))).unwrap();
        let [r0, _, b0] = cloud_colour(&clear_noon, &noon_clouds);
        let [r1, _, b1] = cloud_colour(&clear_evening, &evening_clouds);
        assert!(r0 < b0 * 1.05, "white to bluish grey at noon: {r0} {b0}");
        assert!(r1 > b1 * 1.3, "warm at sunset: {r1} {b1}");
    }

    /// What they cost: `cargo test -p reign_render --all-features --release
    /// cloud_cost -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn cloud_cost() {
        let size = (1280, 720);
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let Ok(mut r) = pollster::block_on(Renderer::headless(size, format)) else { return };
        for coverage in [0.0, 0.3, 0.6, 0.9] {
            let mut frame = || {
                sky(&mut r, (coverage > 0.0).then(|| layer(coverage)), Sun::default(), false);
                r.present(Color::BLACK);
                r.read_offscreen();
            };
            frame();
            let start = std::time::Instant::now();
            for _ in 0..20 {
                frame();
            }
            eprintln!("coverage {coverage}: {:?} a frame", start.elapsed() / 20);
        }
    }
}
