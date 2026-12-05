//! Volumetric fog, like HDRP's Volumetric Fog and Local Volumetric Fog:
//! boxes of drifting fog ([`FogVolume`]) and, optionally, the
//! environment's [`crate::HeightFog`] near the camera, lit by the sun (or
//! the moon) through its shadow cascades, so light shafts fall between
//! whatever blocks it, and by nearby point and spot lights. Moving bodies
//! (the frame's [`crate::Bender`]s) part the fog round them and swirl it.
//!
//! It runs after the world is complete, before depth of field and bloom,
//! so bright shafts bloom:
//!
//! 1. *march*, at a half or a quarter of the world target
//!    ([`VolumetricQuality`]): each pixel's view ray is followed from the
//!    camera to the first surface (the frame-wide depth shared with depth
//!    of field) or [`VolumetricFog::distance`], whichever is nearer, in a
//!    fixed number of steps offset per pixel by interleaved gradient
//!    noise. Each step adds the light the fog there scatters towards the
//!    eye (Henyey-Greenstein's phase for the sun and lights, the
//!    environment for the rest) and takes away what it absorbs. The result
//!    is the light picked up and how much of what's behind shows through;
//! 2. *blur* across then down, only between pixels at about the same
//!    depth, which smooths the steps' noise away;
//! 3. *composite* at full size: each world pixel takes the four nearest
//!    marched ones weighted by how close their depth is to its own (so fog
//!    doesn't bleed over edges), and becomes `world * through + light`.
//!
//! Without volumes and with height fog not marched
//! ([`VolumetricFog::is_active`]), none of it runs and nothing is
//! allocated; pixels no fog reaches are left exactly as they were.

use crate::color::Color;
use crate::math3d::{Mat4, Vec3};
use crate::mesh::{Bender, HeightFog, Wind};

/// The most fog volumes a frame draws; later ones are left out.
pub const MAX_FOG_VOLUMES: usize = 16;
/// How far the sky is, for height fog: rays that never reach a surface
/// stop here.
pub(crate) const SKY_DISTANCE: f32 = 1000.0;
/// Fog parts round a bender out to this many of its radii (a body's
/// bender reaches a little past its collider, for grass: fog clears
/// further).
pub const STIR_RADIUS: f32 = 1.5;
/// Within this many of those, fog swirls round it; it thins within one.
pub const STIR_REACH: f32 = 1.6;
/// Above a bender, fog is pushed up and away too: it parts 1 / this
/// further up than across, a chimney through ground fog.
pub const STIR_UP: f32 = 0.4;

const SCATTER_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;

/// How finely volumetric fog is marched: the resolution and steps along
/// each ray.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VolumetricQuality {
    /// A quarter of the world target across, 24 steps.
    Low,
    /// Half, 32 steps.
    #[default]
    Medium,
    /// Half, 48 steps.
    High,
}

impl VolumetricQuality {
    /// World pixels to a marched pixel, across and down.
    pub fn divisor(self) -> u32 {
        match self {
            VolumetricQuality::Low => 4,
            VolumetricQuality::Medium | VolumetricQuality::High => 2,
        }
    }

    /// Steps along each ray.
    pub fn steps(self) -> u32 {
        match self {
            VolumetricQuality::Low => 24,
            VolumetricQuality::Medium => 32,
            VolumetricQuality::High => 48,
        }
    }
}

/// A box of fog, like HDRP's Local Volumetric Fog.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FogVolume {
    /// Places the box: object to world space.
    pub transform: Mat4,
    /// The box's size in the object's own space, centred on its origin.
    pub size: Vec3,
    /// How thick it is, per unit: light is dimmed by e over `1 / density`.
    pub density: f32,
    /// Its colour in light (albedo).
    pub color: Color,
    /// About how wide its wisps are, in units.
    pub noise_scale: f32,
    /// How patchy it is: 0 even, 1 wisps and gaps.
    pub noise_strength: f32,
    /// How fast its wisps drift on their own, in units a second.
    pub drift: Vec3,
    /// How fast they drift with the frame's directional wind, times its
    /// strength.
    pub wind_speed: f32,
    /// How far in from its sides it fades in, in its own units.
    pub edge_fade: f32,
    /// Parts and swirls round the frame's benders.
    pub reactive: bool,
}

impl Default for FogVolume {
    fn default() -> Self {
        FogVolume {
            transform: Mat4::IDENTITY,
            size: Vec3::new(10.0, 4.0, 10.0),
            density: 0.15,
            color: Color::WHITE,
            noise_scale: 4.0,
            noise_strength: 0.6,
            drift: Vec3::ZERO,
            wind_speed: 1.0,
            edge_fade: 1.0,
            reactive: true,
        }
    }
}

/// A frame's volumetric fog: see the module docs.
#[derive(Clone, Debug, PartialEq)]
pub struct VolumetricFog {
    pub quality: VolumetricQuality,
    /// How much light the fog scatters forward, -1..1 (Henyey-Greenstein's
    /// g): above 0, bright towards the sun.
    pub anisotropy: f32,
    /// How far from the camera it's marched, in units.
    pub distance: f32,
    /// Marches the environment's height fog too, with shadows, up to
    /// `distance`; beyond it, height fog is worked out as without.
    pub height_fog: bool,
    /// The first [`MAX_FOG_VOLUMES`] count.
    pub volumes: Vec<FogVolume>,
}

impl Default for VolumetricFog {
    fn default() -> Self {
        VolumetricFog {
            quality: VolumetricQuality::default(),
            anisotropy: 0.5,
            distance: 64.0,
            height_fog: false,
            volumes: Vec::new(),
        }
    }
}

impl VolumetricFog {
    /// Whether there's anything to march.
    pub fn is_active(&self) -> bool {
        (self.height_fog || !self.volumes.is_empty()) && self.distance > 0.0
    }
}

/// Henyey-Greenstein's phase function: of light travelling at cosine `c`
/// to the view, how much a fog that scatters forward by `g` sends towards
/// the eye, per steradian. It integrates to 1 over the sphere. The shaders
/// use it times 4 pi (`phase_hg4pi`), which is 1 everywhere for `g` 0.
pub fn phase_hg(c: f32, g: f32) -> f32 {
    let g2 = g * g;
    let d = (1.0 + g2 - 2.0 * g * c).max(1e-4);
    (1.0 - g2) / (4.0 * std::f32::consts::PI * d * d.sqrt())
}

/// How much height fog lies along a view ray from height `eye_y` going up
/// by `dir_y` a unit (its direction's y, normalised) between `t0` and `t1`
/// units along: density times distance, integrated exactly. The fog is
/// `fog.density` at and below `fog.height` and thins by `fog.falloff`
/// above. Light gets through by `exp(-depth)`. The `MESH` shader's
/// `height_fog_depth`, which must match.
pub fn height_fog_optical_depth(fog: &HeightFog, eye_y: f32, dir_y: f32, t0: f32, t1: f32) -> f32 {
    let (density, base, f) = (fog.density.max(0.0), fog.height, fog.falloff.max(0.0));
    if t1 <= t0 {
        return 0.0;
    }
    let (mut below, mut a0, mut a1) = (0.0, t0, t1);
    if dir_y.abs() < 1e-6 {
        if eye_y <= base {
            return density * (t1 - t0);
        }
    } else {
        let b = ((base - eye_y) / dir_y).clamp(t0, t1);
        if dir_y > 0.0 {
            below = b - t0;
            a0 = b;
        } else {
            below = t1 - b;
            a1 = b;
        }
    }
    let mut above = 0.0;
    if a1 > a0 {
        let k = density * (-f * (eye_y + dir_y * a0 - base)).exp();
        let (s, len) = (f * dir_y, a1 - a0);
        above = if (s * len).abs() < 1e-4 { k * len } else { k * (1.0 - (-s * len).exp()) / s };
    }
    density * below + above
}

/// Where a ray from `eye` along `dir` is inside a volume's box: from and
/// to how far along (behind the eye too), or `None` if it misses. The
/// shader's slab test.
pub fn box_interval(volume: &FogVolume, eye: Vec3, dir: Vec3) -> Option<(f32, f32)> {
    let to_local = volume.transform.inverse()?;
    let (o, d) = (to_local.transform_point(eye), to_local.transform_vector(dir));
    let half = [volume.size.x.abs() * 0.5, volume.size.y.abs() * 0.5, volume.size.z.abs() * 0.5];
    let (mut near, mut far) = (f32::NEG_INFINITY, f32::INFINITY);
    for ((o, d), h) in [o.x, o.y, o.z].into_iter().zip([d.x, d.y, d.z]).zip(half) {
        if d.abs() < 1e-8 {
            if o.abs() > h {
                return None;
            }
            continue;
        }
        let (a, b) = ((-h - o) / d, (h - o) / d);
        near = near.max(a.min(b));
        far = far.min(a.max(b));
    }
    (far >= near).then_some((near, far))
}

/// How much of a reactive volume's fog a bender clears at `p`: 0 beyond
/// [`STIR_RADIUS`] of its radii (further above it, by [`STIR_UP`]), up to
/// its strength within half that. What
/// the march does round each bender (`fs_volumetric` in the `VOLUMETRIC`
/// shader).
pub fn stir_clearing(p: Vec3, bender: &Bender) -> f32 {
    let r = bender.radius.max(1e-3) * STIR_RADIUS;
    let rel = p - bender.position;
    let up = if rel.y > 0.0 { rel.y * STIR_UP } else { rel.y };
    let d = Vec3::new(rel.x, up, rel.z).length();
    let core = 1.0 - smoothstep(r * 0.5, r, d);
    (bender.strength.clamp(0.0, 1.0) * core).clamp(0.0, 1.0)
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Which way, and how hard, the frame's directional wind blows: what
/// volumes drift with.
pub fn steady_wind(wind: &Wind) -> Vec3 {
    wind.zones
        .iter()
        .take(crate::MAX_WIND_ZONES)
        .filter(|z| !z.spherical)
        .fold(Vec3::ZERO, |sum, z| sum + z.direction.normalize() * z.main)
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuVolume {
    /// World to the box's own space.
    to_local: [[f32; 4]; 4],
    /// Half its size, and its edge fade.
    half: [f32; 4],
    /// Linear colour, density.
    color: [f32; 4],
    /// 1 / noise scale, noise strength, 1 if reactive, unused.
    noise: [f32; 4],
    /// How fast its noise moves, in units a second.
    drift: [f32; 4],
}

/// The `Volumetric` uniform of the `VOLUMETRIC` shader.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniform {
    /// Clip space back to the world, for the main camera.
    inverse: [[f32; 4]; 4],
    /// The eye, and seconds on the wind's clock.
    eye: [f32; 4],
    /// The way it looks, and how far fog is marched.
    forward: [f32; 4],
    /// Anisotropy, steps, volumes, 1 if height fog is marched.
    params: [f32; 4],
    /// The marched size, then the world target's, in pixels.
    size: [f32; 4],
    /// The steady wind.
    wind: [f32; 4],
    volumes: [GpuVolume; MAX_FOG_VOLUMES],
}

impl Uniform {
    fn new(
        fog: &VolumetricFog,
        (view_projection, eye): (Mat4, Vec3),
        wind: &Wind,
        low: (u32, u32),
        full: (u32, u32),
    ) -> Option<Uniform> {
        let (inverse, forward) = crate::ssao::undo_view(&view_projection)?;
        let steady = steady_wind(wind);
        let time = wind.time.unwrap_or_else(crate::wind_seconds);
        let mut volumes = [GpuVolume::default(); MAX_FOG_VOLUMES];
        let mut count = 0;
        for v in fog.volumes.iter().filter(|v| v.density > 0.0) {
            if count == MAX_FOG_VOLUMES {
                log::warn!(
                    "more than {MAX_FOG_VOLUMES} fog volumes in a frame: later ones dropped"
                );
                break;
            }
            let Some(to_local) = v.transform.inverse() else { continue };
            let [r, g, b, _] = v.color.to_linear();
            let drift = v.drift + steady * v.wind_speed;
            volumes[count] = GpuVolume {
                to_local: to_local.cols,
                half: [
                    v.size.x.abs() * 0.5,
                    v.size.y.abs() * 0.5,
                    v.size.z.abs() * 0.5,
                    v.edge_fade.max(0.0),
                ],
                color: [r, g, b, v.density],
                noise: [
                    1.0 / v.noise_scale.max(0.01),
                    v.noise_strength.clamp(0.0, 1.0),
                    if v.reactive { 1.0 } else { 0.0 },
                    0.0,
                ],
                drift: [drift.x, drift.y, drift.z, 0.0],
            };
            count += 1;
        }
        Some(Uniform {
            inverse: inverse.cols,
            eye: [eye.x, eye.y, eye.z, time],
            forward: [forward.x, forward.y, forward.z, fog.distance.max(0.0)],
            params: [
                fog.anisotropy.clamp(-0.95, 0.95),
                fog.quality.steps() as f32,
                count as f32,
                if fog.height_fog { 1.0 } else { 0.0 },
            ],
            size: [low.0 as f32, low.1 as f32, full.0 as f32, full.1 as f32],
            wind: [steady.x, steady.y, steady.z, 0.0],
            volumes,
        })
    }
}

/// The marched targets for one world target size and quality.
struct Targets {
    full: (u32, u32),
    divisor: u32,
    /// Light picked up (rgb) and how much shows through (a): marched into
    /// the first, blurred across into the second, down into the first.
    scatter: [wgpu::TextureView; 2],
    /// The depth each marched pixel stopped at.
    depth: wgpu::TextureView,
}

/// Volumetric fog's pipelines and targets: made the first frame it's on.
pub(crate) struct Volumetric {
    march_layout: wgpu::BindGroupLayout,
    march: wgpu::RenderPipeline,
    texture_layout: wgpu::BindGroupLayout,
    blur: [wgpu::RenderPipeline; 2],
    composite: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    targets: Option<Targets>,
}

/// The march's shader: the `MESH` shader (for its frame, shadows, lights
/// and environment), the `WIND` code, then the march itself.
pub(crate) fn march_source() -> String {
    format!("{}{}", crate::mesh::mesh_shader(), crate::shaders::VOLUMETRIC)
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

impl Volumetric {
    /// `frame_layout` is the mesh pass's frame bindings', which the march
    /// reads as group 0.
    pub(crate) fn new(device: &wgpu::Device, frame_layout: &wgpu::BindGroupLayout) -> Volumetric {
        let march_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("volumetric march layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 20,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                texture_entry(21),
            ],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("volumetric march shader"),
            source: wgpu::ShaderSource::Wgsl(march_source().into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("volumetric march pipeline layout"),
            bind_group_layouts: &[Some(frame_layout), Some(&march_layout)],
            ..Default::default()
        });
        let march = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("volumetric march pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_volumetric"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_volumetric"),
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
            label: Some("volumetric texture layout"),
            entries: &[texture_entry(0), texture_entry(1), texture_entry(2)],
        });
        let resolve = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("volumetric blur shader"),
            source: wgpu::ShaderSource::Wgsl(crate::shaders::VOLUMETRIC_RESOLVE.into()),
        });
        let pipeline = |entry, target| {
            crate::ssao::fullscreen_pipeline(
                device,
                "volumetric pipeline",
                &texture_layout,
                &resolve,
                entry,
                target,
                None,
                1,
            )
        };
        let blur = ["fs_blur_x", "fs_blur_y"]
            .map(|entry| pipeline(entry, crate::ssao::plain_target(SCATTER_FORMAT)));
        // The world times how much shows through, plus the light.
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
        let composite = pipeline(
            "fs_composite",
            wgpu::ColorTargetState {
                format: crate::post::HDR_FORMAT,
                blend: Some(wgpu::BlendState { color: over, alpha: keep }),
                write_mask: wgpu::ColorWrites::ALL,
            },
        );
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("volumetric uniform"),
            size: std::mem::size_of::<Uniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Volumetric { march_layout, march, texture_layout, blur, composite, uniform, targets: None }
    }

    fn make_targets(device: &wgpu::Device, full: (u32, u32), divisor: u32) -> Targets {
        let (width, height) = (full.0.div_ceil(divisor), full.1.div_ceil(divisor));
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
        Targets {
            full,
            divisor,
            scatter: [
                texture("volumetric scatter a", SCATTER_FORMAT),
                texture("volumetric scatter b", SCATTER_FORMAT),
            ],
            depth: texture("volumetric depth", DEPTH_FORMAT),
        }
    }

    /// Marches `fog` seen through `camera` (view-projection and eye) and
    /// lays it over `world` (`size` pixels), stopping at the frame's
    /// `depth`. `frame` is the mesh pass's frame bindings and `wind` its
    /// wind, whose benders stir reactive volumes.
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
        fog: &VolumetricFog,
        camera: (Mat4, Vec3),
        wind: &Wind,
    ) {
        let divisor = fog.quality.divisor();
        if self.targets.as_ref().is_none_or(|t| t.full != size || t.divisor != divisor) {
            self.targets = Some(Self::make_targets(device, size, divisor));
        }
        let Some(t) = &self.targets else { return };
        let low = (size.0.div_ceil(divisor), size.1.div_ceil(divisor));
        let Some(uniform) = Uniform::new(fog, camera, wind, low, size) else { return };
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
        let march_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("volumetric march bind group"),
            layout: &self.march_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 20, resource: self.uniform.as_entire_binding() },
                wgpu::BindGroupEntry {
                    binding: 21,
                    resource: wgpu::BindingResource::TextureView(depth),
                },
            ],
        });
        let reads = |scatter: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("volumetric texture bind group"),
                layout: &self.texture_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(scatter),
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
            })
        };
        let (first, second) = (reads(&t.scatter[0]), reads(&t.scatter[1]));
        {
            let clear = wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color { r: 0.0, g: 0.0, b: 0.0, a: 1.0 }),
                store: wgpu::StoreOp::Store,
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("volumetric march"),
                color_attachments: &[
                    Some(wgpu::RenderPassColorAttachment {
                        view: &t.scatter[0],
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
                timestamp_writes: crate::timing::render("volumetric march"),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.march);
            pass.set_bind_group(0, frame, &[]);
            pass.set_bind_group(1, &march_group, &[]);
            pass.draw(0..3, 0..1);
        }
        let pass = |encoder: &mut wgpu::CommandEncoder,
                    target: &wgpu::TextureView,
                    pipeline: &wgpu::RenderPipeline,
                    group: &wgpu::BindGroup,
                    label| {
            let mut pass = crate::begin_pass_linear(encoder, target, None, label);
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.draw(0..3, 0..1);
        };
        pass(encoder, &t.scatter[1], &self.blur[0], &first, "volumetric blur across");
        pass(encoder, &t.scatter[0], &self.blur[1], &second, "volumetric blur down");
        pass(encoder, world, &self.composite, &first, "volumetric composite");
    }
}

#[cfg(test)]
mod maths_tests {
    use super::*;

    fn fog() -> HeightFog {
        HeightFog { density: 0.2, height: 1.0, falloff: 0.5, ..HeightFog::default() }
    }

    /// The same integral by small steps.
    fn numeric(fog: &HeightFog, eye_y: f32, dir_y: f32, t0: f32, t1: f32) -> f32 {
        let n = 20_000;
        let dt = (t1 - t0) / n as f32;
        (0..n)
            .map(|i| {
                let y = eye_y + dir_y * (t0 + (i as f32 + 0.5) * dt);
                fog.density * (-fog.falloff * (y - fog.height).max(0.0)).exp() * dt
            })
            .sum()
    }

    #[test]
    fn height_fog_is_integrated_exactly_along_the_ray() {
        let f = fog();
        // Rising out of it, falling into it, level above and below, from
        // the eye and from part way along.
        for (eye_y, dir_y, t0, t1) in [
            (0.0, 0.3, 0.0, 40.0),
            (8.0, -0.4, 0.0, 30.0),
            (5.0, 0.0, 0.0, 25.0),
            (0.5, 0.0, 0.0, 25.0),
            (3.0, -0.1, 10.0, 60.0),
            (-2.0, 0.9, 1.0, 9.0),
        ] {
            let exact = height_fog_optical_depth(&f, eye_y, dir_y, t0, t1);
            let steps = numeric(&f, eye_y, dir_y, t0, t1);
            assert!(
                (exact - steps).abs() <= 1e-3 + steps * 2e-3,
                "{eye_y} {dir_y} {t0}..{t1}: {exact} vs {steps}"
            );
        }
        assert_eq!(height_fog_optical_depth(&f, 0.0, 0.5, 5.0, 5.0), 0.0, "nothing between");
        // Low ground far off is hazier than high ground as far off.
        let low = height_fog_optical_depth(&f, 2.0, -0.02, 0.0, 50.0);
        let high = height_fog_optical_depth(&f, 2.0, 0.3, 0.0, 50.0);
        assert!(low > high * 3.0, "{low} vs {high}");
    }

    #[test]
    fn the_phase_function_integrates_to_one_and_leans_forward() {
        for g in [-0.5, 0.0, 0.3, 0.8] {
            // Over the sphere: 2 pi times the integral over the cosine.
            let n = 20_000;
            let total: f32 = (0..n)
                .map(|i| {
                    let c = -1.0 + (i as f32 + 0.5) * 2.0 / n as f32;
                    phase_hg(c, g) * 2.0 / n as f32
                })
                .sum::<f32>()
                * 2.0
                * std::f32::consts::PI;
            assert!((total - 1.0).abs() < 1e-2, "g {g}: {total}");
        }
        let iso = 1.0 / (4.0 * std::f32::consts::PI);
        assert!((phase_hg(0.3, 0.0) - iso).abs() < 1e-6, "even with g 0");
        assert!(phase_hg(1.0, 0.6) > 10.0 * phase_hg(-1.0, 0.6), "forward is brighter");
    }

    #[test]
    fn a_ray_meets_a_volumes_box_where_it_crosses_its_sides() {
        let v = FogVolume {
            transform: Mat4::translation(Vec3::new(0.0, 1.0, -10.0)),
            size: Vec3::new(4.0, 2.0, 6.0),
            ..FogVolume::default()
        };
        let (near, far) = box_interval(&v, Vec3::new(0.0, 1.0, 0.0), -Vec3::Z).unwrap();
        assert!((near - 7.0).abs() < 1e-4 && (far - 13.0).abs() < 1e-4, "{near} {far}");
        assert_eq!(box_interval(&v, Vec3::new(0.0, 5.0, 0.0), -Vec3::Z), None, "above it");
        // Turned a quarter about y and stretched: its 6 deep becomes 6 wide
        // across x, scaled by 2.
        let turned = FogVolume {
            transform: Mat4::rotation_y(std::f32::consts::FRAC_PI_2)
                * Mat4::scale(Vec3::new(2.0, 1.0, 2.0)),
            ..v
        };
        let (near, far) = box_interval(&turned, Vec3::new(-20.0, 0.0, 0.0), Vec3::X).unwrap();
        assert!((near - 14.0).abs() < 1e-3 && (far - 26.0).abs() < 1e-3, "{near} {far}");
        // From inside, it starts behind the eye.
        let (near, far) = box_interval(&v, Vec3::new(0.0, 1.0, -10.0), Vec3::X).unwrap();
        assert!(near < 0.0 && (far - 2.0).abs() < 1e-4);
    }

    #[test]
    fn a_bender_clears_fog_round_it_and_nowhere_else() {
        let b = Bender { position: Vec3::new(2.0, 1.0, 0.0), radius: 1.0, strength: 1.0 };
        assert!((stir_clearing(b.position, &b) - 1.0).abs() < 1e-6, "clear at its heart");
        let partly = stir_clearing(b.position + Vec3::X * 1.1, &b);
        assert!(partly > 0.1 && partly < 0.9, "thinner part way out: {partly}");
        assert_eq!(stir_clearing(b.position + Vec3::Z * 1.6, &b), 0.0, "untouched past it");
        assert_eq!(stir_clearing(b.position - Vec3::Y * 1.6, &b), 0.0, "and below it");
        let above = stir_clearing(b.position + Vec3::Y * 2.5, &b);
        assert!(above > 0.5, "the fog over it is pushed up and away: {above}");
        let weak = Bender { strength: 0.4, ..b };
        assert!(
            (stir_clearing(b.position, &weak) - 0.4).abs() < 1e-6,
            "a fading trail clears less"
        );
    }

    #[test]
    fn volumes_drift_with_directional_wind_only_and_off_is_inactive() {
        let zone = |spherical, direction, main| crate::WindSource {
            spherical,
            direction,
            main,
            ..crate::WindSource::default()
        };
        let wind = Wind {
            zones: vec![zone(false, Vec3::new(0.0, 0.0, 2.0), 3.0), zone(true, Vec3::X, 9.0)],
            ..Wind::default()
        };
        let w = steady_wind(&wind);
        assert!((w - Vec3::new(0.0, 0.0, 3.0)).length() < 1e-6, "{w:?}");
        assert!(!VolumetricFog::default().is_active());
        assert!(VolumetricFog { height_fog: true, ..VolumetricFog::default() }.is_active());
        let one = VolumetricFog { volumes: vec![FogVolume::default()], ..Default::default() };
        assert!(one.is_active());
        assert!(!VolumetricFog { distance: 0.0, ..one }.is_active());
    }

    #[test]
    fn the_shader_is_valid_and_its_uniform_matches() {
        use wgpu::naga;
        let source = march_source();
        let module = naga::front::wgsl::parse_str(&source).expect("the march shader parses");
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator.validate(&module).expect("the march shader is valid");
        let span = module
            .types
            .iter()
            .find_map(|(_, t)| match (&t.name, &t.inner) {
                (Some(name), naga::TypeInner::Struct { span, .. }) if name == "Volumetric" => {
                    Some(*span)
                }
                _ => None,
            })
            .expect("a Volumetric struct");
        assert_eq!(span as usize, std::mem::size_of::<Uniform>());
        let resolve = naga::front::wgsl::parse_str(crate::shaders::VOLUMETRIC_RESOLVE)
            .expect("the resolve shader parses");
        validator.validate(&resolve).expect("the resolve shader is valid");
    }
}

#[cfg(all(test, feature = "hooks"))]
mod tests {
    use super::*;
    use crate::*;

    /// A frame at 640x360 drawn by `draw` over black, as sRGB bytes.
    fn render(draw: impl FnOnce(&mut Renderer)) -> Option<Vec<u8>> {
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let mut r = match pollster::block_on(Renderer::headless((VIEW_WIDTH, VIEW_HEIGHT), format))
        {
            Ok(r) => r,
            Err(e) => {
                eprintln!("No GPU adapter available ({e}): skipping a volumetric fog test");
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
            eye: Vec3::new(0.0, 2.0, 12.0),
            target: Vec3::new(0.0, 2.0, 0.0),
            ..Default::default()
        }
    }

    /// Where `p` lands on the 640x360 frame through `camera`.
    fn pixel(camera: &Camera3D, p: Vec3) -> (u32, u32) {
        let ndc = camera.view_projection(VIEW_ASPECT).transform_point(p);
        let x = ((ndc.x * 0.5 + 0.5) * VIEW_WIDTH as f32) as u32;
        let y = ((0.5 - ndc.y * 0.5) * VIEW_HEIGHT as f32) as u32;
        (x.min(VIEW_WIDTH - 1), y.min(VIEW_HEIGHT - 1))
    }

    /// The mean brightness of the 9x9 pixels round (x, y).
    fn brightness(f: &[u8], (x, y): (u32, u32)) -> f32 {
        let mut sum = 0.0;
        for dy in -4i32..=4 {
            for dx in -4i32..=4 {
                let (px, py) = ((x as i32 + dx) as u32, (y as i32 + dy) as u32);
                let i = ((py * VIEW_WIDTH + px) * 4) as usize;
                sum += f32::from(f[i]) + f32::from(f[i + 1]) + f32::from(f[i + 2]);
            }
        }
        sum / (81.0 * 3.0)
    }

    /// A sun across the view from the left, no ambient light.
    fn side_sun() -> Sun {
        Sun {
            direction: Vec3::new(1.0, -0.25, 0.0),
            intensity: 2.0,
            ambient: Color::BLACK,
            ..Sun::default()
        }
    }

    fn fog_box(reactive: bool) -> FogVolume {
        FogVolume {
            transform: Mat4::translation(Vec3::new(0.0, 2.0, 0.0)),
            size: Vec3::new(24.0, 6.0, 8.0),
            density: 0.25,
            noise_strength: 0.0,
            edge_fade: 0.5,
            reactive,
            ..FogVolume::default()
        }
    }

    fn fog(volumes: Vec<FogVolume>) -> Option<VolumetricFog> {
        Some(VolumetricFog { volumes, quality: VolumetricQuality::High, ..Default::default() })
    }

    /// A lit floor, a cube and a sky: what fog that's off must not touch.
    fn scene(r: &mut Renderer) {
        r.set_environment(Some(Environment::default()));
        r.set_sun(Sun::default());
        r.set_camera3d(&camera());
        r.sky();
        let floor = r.load_mesh(&MeshData::plane(60.0, 60.0));
        let cube = r.load_mesh(&MeshData::cube(2.0));
        let m = r.create_material(&MeshMaterial::default());
        r.draw_mesh(floor, m, &Mat4::IDENTITY, Color::rgb8(120, 160, 90));
        r.draw_mesh(cube, m, &Mat4::translation(Vec3::new(1.0, 1.0, -3.0)), Color::WHITE);
    }

    #[test]
    fn fog_that_is_off_or_out_of_sight_leaves_the_frame_exactly_as_it_was() {
        let Some(plain) = render(scene) else { return };
        let none = render(|r| {
            scene(r);
            r.set_volumetric_fog(Some(VolumetricFog::default()));
        })
        .unwrap();
        assert!(none == plain, "volumetric fog with nothing to march changes nothing");
        let behind = render(|r| {
            scene(r);
            let away = FogVolume {
                transform: Mat4::translation(Vec3::new(0.0, 2.0, 40.0)),
                ..fog_box(true)
            };
            r.set_volumetric_fog(fog(vec![away]));
        })
        .unwrap();
        assert!(behind == plain, "a volume behind the camera changes nothing");
        let thin = render(|r| {
            r.set_environment(Some(Environment {
                height_fog: Some(HeightFog { density: 0.0, ..HeightFog::default() }),
                ..Environment::default()
            }));
            r.set_sun(Sun::default());
            r.set_camera3d(&camera());
            r.sky();
            let floor = r.load_mesh(&MeshData::plane(60.0, 60.0));
            let cube = r.load_mesh(&MeshData::cube(2.0));
            let m = r.create_material(&MeshMaterial::default());
            r.draw_mesh(floor, m, &Mat4::IDENTITY, Color::rgb8(120, 160, 90));
            r.draw_mesh(cube, m, &Mat4::translation(Vec3::new(1.0, 1.0, -3.0)), Color::WHITE);
        })
        .unwrap();
        assert!(thin == plain, "height fog of no density changes nothing");
    }

    #[test]
    fn height_fog_hazes_low_ground_far_off_more_than_high_ground() {
        let cam = Camera3D {
            eye: Vec3::new(0.0, 6.0, 10.0),
            target: Vec3::new(0.0, 6.0, -40.0),
            ..Default::default()
        };
        let (low, high) = (Vec3::new(-6.0, 0.5, -40.0), Vec3::new(6.0, 13.0, -40.0));
        let draw = |height_fog: Option<HeightFog>| {
            render(|r| {
                r.set_environment(Some(Environment { height_fog, ..Environment::default() }));
                r.set_sun(Sun { intensity: 0.0, ambient: Color::BLACK, ..Sun::default() });
                r.set_camera3d(&cam);
                let cube = r.load_mesh(&MeshData::cube(4.0));
                let black = r.create_material(&MeshMaterial {
                    shader: MeshShader::Unlit,
                    ..MeshMaterial::default()
                });
                for p in [low, high] {
                    r.draw_mesh(cube, black, &Mat4::translation(p), Color::BLACK);
                }
            })
        };
        let Some(clear) = draw(None) else { return };
        let hazy = draw(Some(HeightFog {
            color: Color::WHITE,
            density: 0.06,
            height: 1.0,
            falloff: 0.4,
            anisotropy: 0.0,
        }))
        .unwrap();
        let (pl, ph) = (pixel(&cam, low), pixel(&cam, high));
        assert!(brightness(&clear, pl) < 3.0 && brightness(&clear, ph) < 3.0, "black cubes");
        let (bl, bh) = (brightness(&hazy, pl), brightness(&hazy, ph));
        assert!(bl > 120.0, "low ground far off is deep in the fog: {bl}");
        assert!(bh < bl * 0.5, "high ground as far off is clearer: {bh} vs {bl}");
    }

    #[test]
    fn sunlit_fog_is_brighter_than_fog_in_a_shadow_a_light_shaft() {
        let cam = camera();
        let draw = |wall: bool| {
            render(|r| {
                r.set_sun(side_sun());
                r.set_camera3d(&cam);
                // A wall across the sun's way at x = -3, as deep as the fog:
                // the fog to its right is in its shadow, and the view of
                // the fog to its left passes in front of it.
                let slab = r.load_mesh(&MeshData::cube(1.0));
                let m = r.create_material(&MeshMaterial::default());
                let place = Mat4::translation(Vec3::new(-3.0, 4.0, 0.0))
                    * Mat4::scale(Vec3::new(0.3, 10.0, 8.0));
                if wall {
                    r.draw_mesh(slab, m, &place, Color::BLACK);
                } else {
                    // The same frame without a shadow: the wall far away.
                    let gone = Mat4::translation(Vec3::new(0.0, -200.0, 0.0));
                    r.draw_mesh(slab, m, &gone, Color::BLACK);
                }
                r.set_volumetric_fog(fog(vec![fog_box(false)]));
            })
        };
        let Some(shadowed) = draw(true) else { return };
        let open = draw(false).unwrap();
        let (lit, dark) =
            (pixel(&cam, Vec3::new(-7.0, 2.0, 0.0)), pixel(&cam, Vec3::new(4.0, 2.0, 0.0)));
        let (bl, bd) = (brightness(&shadowed, lit), brightness(&shadowed, dark));
        assert!(bl > 40.0, "the fog in the sun glows: {bl}");
        assert!(bd < bl * 0.5, "the fog in the wall's shadow is darker: {bd} vs {bl}");
        let bo = brightness(&open, dark);
        assert!(bo > bd * 2.0, "and lit without the wall: {bo} vs {bd}");
    }

    /// A spotlight shining down into a box of fog at night, from 5 units
    /// over its middle, with a slab under the light (`blocked`) or out of
    /// the way.
    fn night_beam(r: &mut Renderer, cam: &Camera3D, blocked: bool) {
        r.set_sun(Sun { intensity: 0.0, ambient: Color::BLACK, ..Sun::default() });
        r.set_camera3d(cam);
        r.light3d(&PointLight3D {
            position: Vec3::new(0.0, 7.0, 0.0),
            color: Color::WHITE,
            intensity: 60.0,
            range: 14.0,
            spot: Some(Spot { direction: -Vec3::Y, inner_angle: 0.2, outer_angle: 0.34 }),
            shadows: true,
        });
        let slab = r.load_mesh(&MeshData::cube(1.0));
        let m = r.create_material(&MeshMaterial::default());
        let at = if blocked { Vec3::new(0.0, 5.0, 0.0) } else { Vec3::new(0.0, -200.0, 0.0) };
        r.draw_mesh(
            slab,
            m,
            &(Mat4::translation(at) * Mat4::scale(Vec3::new(1.2, 0.2, 1.2))),
            Color::BLACK,
        );
        r.set_volumetric_fog(fog(vec![fog_box(false)]));
    }

    #[test]
    fn a_spotlight_makes_a_cone_in_the_fog_with_shadows_cut_out_of_it() {
        let cam = camera();
        let Some(open) = render(|r| night_beam(r, &cam, false)) else { return };
        let blocked = render(|r| night_beam(r, &cam, true)).unwrap();
        let beam = pixel(&cam, Vec3::new(0.0, 1.0, 0.0));
        let beside = pixel(&cam, Vec3::new(-6.0, 1.0, 0.0));
        let (bb, bs) = (brightness(&open, beam), brightness(&open, beside));
        assert!(bb > 30.0, "the fog in the cone glows: {bb}");
        assert!(bs < bb * 0.15, "and outside it is dark: {bs} vs {bb}");
        let shadowed = brightness(&blocked, beam);
        assert!(shadowed < bb * 0.6, "the slab's shadow darkens the beam: {shadowed} vs {bb}");
    }

    #[test]
    fn lamps_glow_in_thin_height_fog_without_volumetrics() {
        let cam = Camera3D {
            eye: Vec3::new(0.0, 2.0, 12.0),
            target: Vec3::new(0.0, 2.0, 0.0),
            ..Default::default()
        };
        let draw = |lamp: bool| {
            render(|r| {
                r.set_environment(Some(Environment {
                    height_fog: Some(HeightFog {
                        color: Color::WHITE,
                        density: 0.05,
                        height: 3.0,
                        falloff: 0.3,
                        anisotropy: 0.3,
                    }),
                    ..Environment::default()
                }));
                r.set_sun(Sun { intensity: 0.0, ambient: Color::BLACK, ..Sun::default() });
                r.set_camera3d(&cam);
                if lamp {
                    r.light3d(&PointLight3D {
                        position: Vec3::new(0.0, 2.0, 0.0),
                        color: Color::WHITE,
                        intensity: 20.0,
                        range: 8.0,
                        spot: None,
                        shadows: false,
                    });
                }
                // A black wall behind, for the fog to be seen against.
                let wall = r.load_mesh(&MeshData::cube(1.0));
                let black = r.create_material(&MeshMaterial {
                    shader: MeshShader::Unlit,
                    ..MeshMaterial::default()
                });
                let place = Mat4::translation(Vec3::new(0.0, 2.0, -10.0))
                    * Mat4::scale(Vec3::new(60.0, 30.0, 1.0));
                r.draw_mesh(wall, black, &place, Color::BLACK);
            })
        };
        let Some(dark) = draw(false) else { return };
        let lit = draw(true).unwrap();
        let near = pixel(&cam, Vec3::new(0.0, 2.6, 0.0));
        let far = pixel(&cam, Vec3::new(-9.0, 7.0, 0.0));
        let (bd, bl) = (brightness(&dark, near), brightness(&lit, near));
        assert!(bl > bd + 25.0, "a lamp glows in the fog round it: {bl} vs {bd}");
        let (fd, fl) = (brightness(&dark, far), brightness(&lit, far));
        assert!(fl - fd < (bl - bd) * 0.3, "less far from it: {fl} vs {fd}");
    }

    #[test]
    fn a_body_moving_through_reactive_fog_parts_it() {
        let cam = camera();
        let at = Vec3::new(0.0, 2.0, 0.0);
        let draw = |reactive: bool, bender: bool| {
            render(|r| {
                r.set_sun(side_sun());
                r.set_camera3d(&cam);
                let benders = if bender {
                    vec![Bender { position: at, radius: 3.0, strength: 1.0 }]
                } else {
                    Vec::new()
                };
                r.set_wind(Wind { benders, time: Some(1.0), ..Wind::default() });
                r.set_volumetric_fog(fog(vec![fog_box(reactive)]));
            })
        };
        let Some(even) = draw(true, false) else { return };
        let parted = draw(true, true).unwrap();
        let unmoved = draw(false, true).unwrap();
        let p = pixel(&cam, at);
        let (be, bp) = (brightness(&even, p), brightness(&parted, p));
        assert!(bp < be * 0.85, "thinner round the body: {bp} vs {be}");
        assert!(unmoved == even, "fog that isn't reactive ignores it");
        let aside = pixel(&cam, Vec3::new(-8.0, 2.0, 0.0));
        assert!((brightness(&parted, aside) - brightness(&even, aside)).abs() < 2.0, "only there");
    }
}
