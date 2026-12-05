//! Depth of field, like URP's Volume override: what's nearer or further
//! than the focus blurs, by how far, in HDR before bloom and grading.
//!
//! **Depth.** A frame-wide texture of distances along the view (one float a
//! pixel, the world target's size) is cleared to
//! [`DepthOfField::background_distance`] when the frame starts. Sprites
//! queued with a depth ([`crate::Renderer::set_sprite_depth`]) write theirs
//! where they cover (alpha over a half), in draw order, after the world
//! pass they're drawn in; each run of meshes writes the distance of every
//! pixel it drew from its own depth buffer (the first sample when
//! multisampled, the world pixel's when pixelated) after the run. Later
//! draws overwrite earlier ones, as they cover them. Everything else
//! (rectangles, fog, water, unmarked sprites) leaves it as it was.
//!
//! **Blur** (after the world is complete, before lighting and bloom), after
//! the Bokeh filter of Unity's post-processing stack:
//!
//! 1. *prefilter*, half size: each texel takes its 2x2 world pixels and
//!    their circles of confusion ([`DepthOfField::circle_of_confusion`],
//!    negative in front of the focus), weighted by their blur and against
//!    fireflies, keeping the strongest circle; in-focus colour fades out;
//! 2. *gather*, half size: [`kernel`] taps over a disc as wide as the
//!    largest circle. A tap counts for the background if both it and the
//!    pixel are blurred that far (so sharp things don't bleed backwards),
//!    and for the foreground if it is itself blurred that far (so near
//!    things spread over what's behind them). The foreground's coverage is
//!    the result's alpha;
//! 3. *postfilter*, half size: a small tent, against ringing between taps;
//! 4. *combine*, full size: blended over the world by how far behind the
//!    focus each full-size pixel is, and by the foreground's coverage.
//!    Pixels in focus (with no blurred foreground over them) are left
//!    exactly as they were.
//!
//! Off, none of it runs and nothing is allocated.
//!
//! **Sharing the depth.** Volumetric fog stops its rays at surfaces by the
//! same depth: with fog on and depth of field off, a frame is begun with
//! no settings ([`Dof::begin`] with `None`), which keeps the depth up to
//! date and skips the blur.

use crate::math3d::{Mat4, Vec3};

/// How [`DepthOfField`] decides what's blurred.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DofMode {
    /// Ranges, like URP's Gaussian mode: sharp up to `start`, blurring more
    /// until `end`, fully blurred past it (by `max_radius`). With `near`,
    /// (blurriest at, sharp from): things nearer than its second distance
    /// blur too, fully at its first.
    Gaussian { start: f32, end: f32, near: Option<(f32, f32)> },
    /// A real lens, like URP's Bokeh mode: sharp at `focus_distance`
    /// (units, taken as metres), blurring both ways by the aperture
    /// (f-stop: smaller blurs more) and focal length (mm: longer blurs
    /// more), on a 35 mm film frame. Blur is still capped by `max_radius`.
    Bokeh { focus_distance: f32, aperture: f32, focal_length: f32 },
}

impl Default for DofMode {
    fn default() -> Self {
        DofMode::Gaussian { start: 10.0, end: 30.0, near: None }
    }
}

/// How many taps the blur takes for each pixel (at half size).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DofQuality {
    /// 22 taps.
    Low,
    /// 43 taps.
    #[default]
    Medium,
    /// 71 taps.
    High,
}

impl DofQuality {
    /// Rings round the centre tap.
    fn rings(self) -> usize {
        match self {
            DofQuality::Low => 2,
            DofQuality::Medium => 3,
            DofQuality::High => 4,
        }
    }
}

/// Depth of field's settings: see the module docs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DepthOfField {
    pub mode: DofMode,
    /// The widest blur, as a radius in world pixels (of the 640x360 view).
    pub max_radius: f32,
    pub quality: DofQuality,
    /// How far away pixels nothing gave a depth to are: the 2D world under
    /// the meshes, the sky. Far, so it blurs as background.
    pub background_distance: f32,
}

impl Default for DepthOfField {
    fn default() -> Self {
        DepthOfField {
            mode: DofMode::default(),
            max_radius: 6.0,
            quality: DofQuality::default(),
            background_distance: 1.0e6,
        }
    }
}

/// The height of the film frame [`DofMode::Bokeh`] is worked out on: 35 mm
/// film's 24 mm.
pub const FILM_HEIGHT: f32 = 0.024;

/// The most runs of meshes a frame can give depth of field their depth;
/// later ones are left out of it.
pub(crate) const MAX_RUNS: usize = 64;

/// Each run's uniform lives this far apart, for dynamic offsets.
const STRIDE: u64 = 256;

const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;
const HALF_FORMAT: wgpu::TextureFormat = crate::post::HDR_FORMAT;

impl DepthOfField {
    /// The blur at `distance` along the view: the radius of its circle of
    /// confusion in world pixels, negative in front of the focus, at most
    /// `max_radius` either way.
    pub fn circle_of_confusion(&self, distance: f32) -> f32 {
        let max = self.max_radius.max(0.0);
        let c = match self.mode {
            DofMode::Gaussian { start, end, near } => {
                let far = ((distance - start) / (end - start).max(1e-4)).clamp(0.0, 1.0);
                let near = near.map_or(0.0, |(blurriest, sharp)| {
                    ((sharp - distance) / (sharp - blurriest).max(1e-4)).clamp(0.0, 1.0)
                });
                (far - near) * max
            }
            DofMode::Bokeh { .. } => {
                let (focus, k) = self.lens();
                (distance - focus) * k / distance.max(1e-5)
            }
        };
        c.clamp(-max, max)
    }

    /// For [`DofMode::Bokeh`]: the focus distance, and how many world
    /// pixels of blur each unit of (distance - focus) / distance makes.
    fn lens(&self) -> (f32, f32) {
        let DofMode::Bokeh { focus_distance, aperture, focal_length } = self.mode else {
            return (0.0, 0.0);
        };
        let f = (focal_length / 1000.0).max(1e-4);
        let focus = focus_distance.max(f + 1e-3);
        // The thin lens: a point at distance d images as a disc
        // f² (d - focus) / (N (focus - f) d) across, on the film.
        let diameter = f * f / (aperture.max(0.1) * (focus - f));
        (focus, diameter / FILM_HEIGHT * 0.5 * crate::VIEW_HEIGHT as f32)
    }
}

/// Where the gather's taps go, in units of the widest blur: the centre,
/// then rings of 7, 14, 21… taps, evenly spaced out to the edge, each ring
/// turned a little against the one inside so they don't line up.
pub fn kernel(quality: DofQuality) -> Vec<[f32; 2]> {
    let rings = quality.rings();
    let mut taps = vec![[0.0, 0.0]];
    for ring in 1..=rings {
        let count = 7 * ring;
        let radius = ring as f32 / rings as f32;
        for i in 0..count {
            let angle = std::f32::consts::TAU * (i as f32 + 0.5 * (ring % 2) as f32) / count as f32;
            taps.push([radius * angle.cos(), radius * angle.sin()]);
        }
    }
    taps
}

/// The blur shader with `quality`'s kernel written in.
pub(crate) fn blur_source(quality: DofQuality) -> String {
    let taps = kernel(quality);
    let values =
        taps.iter().map(|[x, y]| format!("vec2({x:.6}, {y:.6})")).collect::<Vec<_>>().join(", ");
    let source = format!("{}\n{}", crate::shaders::FULLSCREEN, crate::shaders::DOF);
    source.replace("TAPS_COUNT", &taps.len().to_string()).replace("KERNEL_VALUES", &values)
}

/// The mesh depth shader for a depth buffer that is multisampled or not.
pub(crate) fn mesh_depth_source(multisampled: bool) -> String {
    let (depth, samples) = if multisampled {
        ("texture_depth_multisampled_2d", crate::MSAA_SAMPLES)
    } else {
        ("texture_depth_2d", 1)
    };
    crate::shaders::DOF_MESH_DEPTH
        .replace("DEPTH_TYPE", depth)
        .replace("SAMPLES", &samples.to_string())
}

/// Mirrors `Dof` in the WGSL.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct BlurUniform {
    /// 0 Gaussian, 1 Bokeh; the widest blur in full-size pixels; full-size
    /// pixels per world pixel; the widest blur in half-size texels.
    params: [f32; 4],
    /// Gaussian: start, end, near blurriest, near sharp.
    ranges: [f32; 4],
    /// Bokeh: focus, world pixels per unit; whether Gaussian blurs near.
    lens: [f32; 4],
}

impl BlurUniform {
    fn new(settings: &DepthOfField, scale: f32) -> BlurUniform {
        let max = settings.max_radius.max(0.0);
        let (mode, ranges, near) = match settings.mode {
            DofMode::Gaussian { start, end, near } => {
                let (a, b) = near.unwrap_or((0.0, 0.0));
                (0.0, [start, end, a, b], if near.is_some() { 1.0 } else { 0.0 })
            }
            DofMode::Bokeh { .. } => (1.0, [0.0; 4], 0.0),
        };
        let (focus, k) = settings.lens();
        BlurUniform {
            params: [mode, max * scale, scale, max * scale * 0.5],
            ranges,
            lens: [focus, k, near, 0.0],
        }
    }
}

/// Mirrors `Gather` in the mesh depth shader.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct DepthUniform {
    inverse: [[f32; 4]; 4],
    eye: [f32; 4],
    forward: [f32; 4],
    /// The world target's size in pixels.
    size: [f32; 4],
}

/// Textures for one world target size, and the bind groups over them.
struct Targets {
    size: (u32, u32),
    depth: wgpu::TextureView,
    half: [wgpu::TextureView; 2],
    prefilter: wgpu::BindGroup,
    gather: wgpu::BindGroup,
    postfilter: wgpu::BindGroup,
    combine: wgpu::BindGroup,
}

/// Depth of field's pipelines and targets: made the first frame it's on.
pub(crate) struct Dof {
    layout: wgpu::BindGroupLayout,
    prefilter: wgpu::RenderPipeline,
    gather: (DofQuality, wgpu::RenderPipeline),
    postfilter: wgpu::RenderPipeline,
    combine: wgpu::RenderPipeline,
    sprite_depth: wgpu::RenderPipeline,
    rect_depth: wgpu::RenderPipeline,
    depth_layouts: [wgpu::BindGroupLayout; 2],
    depth_pipelines: [wgpu::RenderPipeline; 2],
    linear: wgpu::Sampler,
    uniform: wgpu::Buffer,
    depth_uniforms: wgpu::Buffer,
    targets: Option<Targets>,
    /// This frame's settings (`None`: only the depth, for volumetric fog)
    /// and runs of meshes so far, while it's on.
    frame: Option<(Option<DepthOfField>, usize)>,
}

fn texture_entry(binding: u32, filterable: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

impl Dof {
    /// `sprite_layout` is how sprites' textures are bound and
    /// `sprite_attributes` their instances' attributes, `sprite_stride`
    /// apart: the sprite depth pass draws them again.
    pub(crate) fn new(
        device: &wgpu::Device,
        sprite_layout: &wgpu::BindGroupLayout,
        sprite_attributes: &[wgpu::VertexAttribute],
        sprite_stride: u64,
    ) -> Dof {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("dof layout"),
            entries: &[
                texture_entry(0, true),
                texture_entry(1, false),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let quality = DofQuality::default();
        let blur = Self::blur_shader(device, quality);
        let plain = |format| crate::ssao::plain_target(format);
        let pipeline = |entry, target| {
            crate::ssao::fullscreen_pipeline(
                device,
                "dof pipeline",
                &layout,
                &blur,
                entry,
                target,
                None,
                1,
            )
        };
        let prefilter = pipeline("fs_prefilter", plain(HALF_FORMAT));
        let gather = pipeline("fs_gather", plain(HALF_FORMAT));
        let postfilter = pipeline("fs_postfilter", plain(HALF_FORMAT));
        let over = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::SrcAlpha,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        };
        let keep = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::Zero,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let combine = pipeline(
            "fs_combine",
            wgpu::ColorTargetState {
                format: crate::post::HDR_FORMAT,
                blend: Some(wgpu::BlendState { color: over, alpha: keep }),
                write_mask: wgpu::ColorWrites::ALL,
            },
        );
        let depth_layout = |multisampled| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("dof mesh depth layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: true,
                            min_binding_size: wgpu::BufferSize::new(
                                std::mem::size_of::<DepthUniform>() as u64,
                            ),
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Depth,
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled,
                        },
                        count: None,
                    },
                ],
            })
        };
        let depth_layouts = [depth_layout(false), depth_layout(true)];
        let depth_pipelines = [false, true].map(|multisampled| {
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("dof mesh depth shader"),
                source: wgpu::ShaderSource::Wgsl(mesh_depth_source(multisampled).into()),
            });
            crate::ssao::fullscreen_pipeline(
                device,
                "dof mesh depth pipeline",
                &depth_layouts[usize::from(multisampled)],
                &shader,
                "fs_main",
                plain(DEPTH_FORMAT),
                None,
                1,
            )
        });
        let sprite_depth =
            sprite_depth_pipeline(device, sprite_layout, sprite_attributes, sprite_stride);
        let rect_depth = rect_depth_pipeline(device);
        let linear = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("dof sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("dof uniform"),
            size: std::mem::size_of::<BlurUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let depth_uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("dof mesh depth uniforms"),
            size: STRIDE * MAX_RUNS as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Dof {
            layout,
            prefilter,
            gather: (quality, gather),
            postfilter,
            combine,
            sprite_depth,
            rect_depth,
            depth_layouts,
            depth_pipelines,
            linear,
            uniform,
            depth_uniforms,
            targets: None,
            frame: None,
        }
    }

    fn blur_shader(device: &wgpu::Device, quality: DofQuality) -> wgpu::ShaderModule {
        device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("dof shader"),
            source: wgpu::ShaderSource::Wgsl(blur_source(quality).into()),
        })
    }

    /// Drops the targets, which read the old world target: for when it's
    /// made again.
    pub(crate) fn forget_targets(&mut self) {
        self.targets = None;
    }

    /// Starts a frame with depth of field: clears the depth to the
    /// background, for a world target of `size` pixels read through `world`.
    /// With `settings` `None`, only the depth is kept (for volumetric fog):
    /// [`Dof::render`] then blurs nothing.
    pub(crate) fn begin(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        world: &wgpu::TextureView,
        size: (u32, u32),
        settings: Option<DepthOfField>,
    ) {
        if let Some(settings) = settings
            && settings.quality != self.gather.0
        {
            let shader = Self::blur_shader(device, settings.quality);
            let pipeline = crate::ssao::fullscreen_pipeline(
                device,
                "dof pipeline",
                &self.layout,
                &shader,
                "fs_gather",
                crate::ssao::plain_target(HALF_FORMAT),
                None,
                1,
            );
            self.gather = (settings.quality, pipeline);
        }
        if self.targets.as_ref().is_none_or(|t| t.size != size) {
            self.targets = Some(self.make_targets(device, world, size));
        }
        let Some(t) = &self.targets else { return };
        let background =
            settings.map_or(DepthOfField::default().background_distance, |s| s.background_distance);
        let far = background as f64;
        let clear = wgpu::Color { r: far, g: 0.0, b: 0.0, a: 0.0 };
        drop(depth_pass(encoder, &t.depth, wgpu::LoadOp::Clear(clear), "dof depth clear"));
        self.frame = Some((settings, 0));
    }

    fn make_targets(
        &self,
        device: &wgpu::Device,
        world: &wgpu::TextureView,
        size: (u32, u32),
    ) -> Targets {
        let texture = |label, (width, height): (u32, u32), format| {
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
        let depth = texture("dof depth", size, DEPTH_FORMAT);
        let half_size = (size.0.div_ceil(2), size.1.div_ceil(2));
        let half = [
            texture("dof half a", half_size, HALF_FORMAT),
            texture("dof half b", half_size, HALF_FORMAT),
        ];
        let bind = |color: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("dof bind group"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(color),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&depth),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.linear),
                    },
                    wgpu::BindGroupEntry { binding: 3, resource: self.uniform.as_entire_binding() },
                ],
            })
        };
        let prefilter = bind(world);
        let gather = bind(&half[0]);
        let postfilter = bind(&half[1]);
        let combine = bind(&half[0]);
        Targets { size, depth: depth.clone(), half, prefilter, gather, postfilter, combine }
    }

    /// Whether a frame with depth of field (or only its depth) is under way.
    pub(crate) fn on(&self) -> bool {
        self.frame.is_some()
    }

    /// This frame's depth (distances along the view, one float a pixel of
    /// the world target), while a frame is under way.
    pub(crate) fn depth(&self) -> Option<&wgpu::TextureView> {
        self.targets.as_ref().filter(|_| self.on()).map(|t| &t.depth)
    }

    /// The pipeline drawing sprites' depths (vertex buffers: the sprites,
    /// then one f32 depth each; bind group 0: the sprite's texture).
    pub(crate) fn sprite_pipeline(&self) -> &wgpu::RenderPipeline {
        &self.sprite_depth
    }

    /// The pipeline drawing rectangles' depths (vertex buffers: the
    /// rectangles, then one f32 depth each).
    pub(crate) fn rect_pipeline(&self) -> &wgpu::RenderPipeline {
        &self.rect_depth
    }

    /// Starts a pass drawing sprites' depths over the depth so far, with
    /// [`Dof::sprite_pipeline`] set; `None` when depth of field is off.
    pub(crate) fn sprite_pass<'e>(
        &self,
        encoder: &'e mut wgpu::CommandEncoder,
    ) -> Option<wgpu::RenderPass<'e>> {
        let t = self.targets.as_ref().filter(|_| self.on())?;
        let mut pass = depth_pass(encoder, &t.depth, wgpu::LoadOp::Load, "dof sprite depth");
        pass.set_pipeline(&self.sprite_depth);
        Some(pass)
    }

    /// Writes the distance of each pixel a run of meshes drew, from its
    /// `depth` buffer (and whether it's multisampled), seen through a
    /// view-projection from an eye: [`crate::mesh::MeshPass::run_depth`]
    /// and `run_view`.
    pub(crate) fn mesh_depth(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        (depth, multisampled): (&wgpu::TextureView, bool),
        (view_projection, eye): (Mat4, Vec3),
    ) {
        let Some((_, runs)) = &mut self.frame else { return };
        let Some(t) = &self.targets else { return };
        let run = *runs;
        if run >= MAX_RUNS {
            log::warn!("more than {MAX_RUNS} runs of meshes: later ones get no depth of field");
            return;
        }
        let Some((inverse, forward)) = crate::ssao::undo_view(&view_projection) else { return };
        *runs += 1;
        let uniform = DepthUniform {
            inverse: inverse.cols,
            eye: [eye.x, eye.y, eye.z, 1.0],
            forward: [forward.x, forward.y, forward.z, 0.0],
            size: [t.size.0 as f32, t.size.1 as f32, 0.0, 0.0],
        };
        let offset = run as u64 * STRIDE;
        queue.write_buffer(&self.depth_uniforms, offset, bytemuck::bytes_of(&uniform));
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("dof mesh depth bind group"),
            layout: &self.depth_layouts[usize::from(multisampled)],
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &self.depth_uniforms,
                        offset: 0,
                        size: wgpu::BufferSize::new(std::mem::size_of::<DepthUniform>() as u64),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(depth),
                },
            ],
        });
        let mut pass = depth_pass(encoder, &t.depth, wgpu::LoadOp::Load, "dof mesh depth");
        pass.set_pipeline(&self.depth_pipelines[usize::from(multisampled)]);
        pass.set_bind_group(0, &group, &[offset as u32]);
        pass.draw(0..3, 0..1);
    }

    /// Blurs the finished `world` (the HDR target, `scale` screen pixels
    /// per world pixel) by this frame's depth, and ends the frame.
    pub(crate) fn render(
        &mut self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        world: &wgpu::TextureView,
        scale: f32,
    ) {
        let Some((settings, _)) = self.frame.take() else { return };
        let (Some(settings), Some(t)) = (settings, &self.targets) else { return };
        if settings.max_radius <= 0.0 {
            return;
        }
        let uniform = BlurUniform::new(&settings, scale);
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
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
        pass(encoder, &t.half[0], &self.prefilter, &t.prefilter, "dof prefilter");
        pass(encoder, &t.half[1], &self.gather.1, &t.gather, "dof gather");
        pass(encoder, &t.half[0], &self.postfilter, &t.postfilter, "dof postfilter");
        pass(encoder, world, &self.combine, &t.combine, "dof combine");
    }
}

/// A pass over the depth texture.
fn depth_pass<'e>(
    encoder: &'e mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
    label: &str,
) -> wgpu::RenderPass<'e> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: crate::timing::render(label),
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

/// The sprite shader's vertex stage, with each instance's depth from a
/// second buffer, writing that depth where the sprite covers.
fn sprite_depth_pipeline(
    device: &wgpu::Device,
    sprite_layout: &wgpu::BindGroupLayout,
    sprite_attributes: &[wgpu::VertexAttribute],
    sprite_stride: u64,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("dof sprite depth shader"),
        source: wgpu::ShaderSource::Wgsl(crate::shaders::SPRITE_DEPTH.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("dof sprite depth layout"),
        bind_group_layouts: &[Some(sprite_layout)],
        ..Default::default()
    });
    const DEPTH: [wgpu::VertexAttribute; 1] = wgpu::vertex_attr_array![6 => Float32];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("dof sprite depth pipeline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[
                Some(wgpu::VertexBufferLayout {
                    array_stride: sprite_stride,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: sprite_attributes,
                }),
                Some(wgpu::VertexBufferLayout {
                    array_stride: 4,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &DEPTH,
                }),
            ],
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(crate::ssao::plain_target(DEPTH_FORMAT))],
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// Rectangles' depths, like [`sprite_depth_pipeline`]: a rectangle's
/// instance is four vec2/vec4 attributes (see `RectInstance`).
fn rect_depth_pipeline(device: &wgpu::Device) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("dof rect depth shader"),
        source: wgpu::ShaderSource::Wgsl(crate::shaders::RECT_DEPTH.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("dof rect depth layout"),
        ..Default::default()
    });
    const RECT: [wgpu::VertexAttribute; 4] =
        wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32x2, 3 => Float32x4];
    const DEPTH: [wgpu::VertexAttribute; 1] = wgpu::vertex_attr_array![4 => Float32];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("dof rect depth pipeline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[
                Some(wgpu::VertexBufferLayout {
                    array_stride: 40,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &RECT,
                }),
                Some(wgpu::VertexBufferLayout {
                    array_stride: 4,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &DEPTH,
                }),
            ],
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(crate::ssao::plain_target(DEPTH_FORMAT))],
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

#[cfg(test)]
mod maths_tests {
    use super::*;

    fn gaussian(near: Option<(f32, f32)>) -> DepthOfField {
        DepthOfField {
            mode: DofMode::Gaussian { start: 10.0, end: 20.0, near },
            max_radius: 8.0,
            ..DepthOfField::default()
        }
    }

    #[test]
    fn everything_is_off_by_default() {
        let e = crate::CameraEffects::default();
        assert_eq!(e.depth_of_field, None);
        assert_eq!(e.tonemapping, crate::Tonemapping::Soft);
        assert_eq!(e.chromatic_aberration, 0.0);
        assert_eq!(e.white_balance, crate::WhiteBalance { temperature: 0.0, tint: 0.0 });
        assert_eq!(e.lens_distortion.intensity, 0.0);
        assert_eq!(e.bloom_tint, crate::Color::WHITE);
        assert_eq!(e.roll, 0.0);
        // Turned on with its defaults, the background blurs and nothing near.
        let d = DepthOfField::default();
        assert!(d.max_radius > 0.0 && d.background_distance > 1000.0);
        assert_eq!(d.circle_of_confusion(d.background_distance), d.max_radius);
        assert_eq!(d.circle_of_confusion(1.0), 0.0);
    }

    #[test]
    fn gaussian_blurs_between_its_distances() {
        let d = gaussian(None);
        assert_eq!(d.circle_of_confusion(5.0), 0.0, "sharp before start");
        assert_eq!(d.circle_of_confusion(10.0), 0.0);
        assert!((d.circle_of_confusion(15.0) - 4.0).abs() < 1e-5, "half way, half blurred");
        assert_eq!(d.circle_of_confusion(20.0), 8.0);
        assert_eq!(d.circle_of_confusion(500.0), 8.0, "no more than the widest");
        assert_eq!(d.circle_of_confusion(0.5), 0.0, "nothing near without near blur");
        let d = gaussian(Some((1.0, 3.0)));
        assert_eq!(d.circle_of_confusion(0.5), -8.0, "in front: negative");
        assert!((d.circle_of_confusion(2.0) + 4.0).abs() < 1e-5);
        assert_eq!(d.circle_of_confusion(3.0), 0.0);
        assert_eq!(d.circle_of_confusion(5.0), 0.0);
    }

    #[test]
    fn bokeh_follows_the_thin_lens() {
        let d = DepthOfField {
            mode: DofMode::Bokeh { focus_distance: 5.0, aperture: 2.0, focal_length: 50.0 },
            max_radius: 100.0,
            ..DepthOfField::default()
        };
        // f² (d - P) / (N (P - f) d), on 24 mm of film 360 pixels high,
        // halved for a radius.
        let f = 0.05f32;
        let expect =
            |at: f32| f * f * (at - 5.0) / (2.0 * (5.0 - f) * at) / FILM_HEIGHT * 0.5 * 360.0;
        for at in [1.0, 2.5, 5.0, 10.0, 100.0] {
            let c = d.circle_of_confusion(at);
            assert!((c - expect(at)).abs() < 1e-4, "{at}: {c} vs {}", expect(at));
        }
        assert_eq!(d.circle_of_confusion(5.0), 0.0, "sharp at the focus");
        assert!(d.circle_of_confusion(2.0) < 0.0 && d.circle_of_confusion(9.0) > 0.0);
        // Wider apertures (smaller f-stops) and longer lenses blur more.
        let with = |aperture, focal_length| DepthOfField {
            mode: DofMode::Bokeh { focus_distance: 5.0, aperture, focal_length },
            ..d
        };
        let far = |d: DepthOfField| d.circle_of_confusion(50.0);
        assert!(far(with(1.4, 50.0)) > far(with(2.8, 50.0)));
        assert!(far(with(2.0, 85.0)) > far(with(2.0, 50.0)));
        // Never more than the widest.
        let capped = DepthOfField { max_radius: 1.0, ..with(1.0, 200.0) };
        assert_eq!(capped.circle_of_confusion(1000.0), 1.0);
        assert_eq!(capped.circle_of_confusion(0.3), -1.0);
    }

    #[test]
    fn the_kernel_fills_the_disc_in_rings() {
        for (quality, taps) in
            [(DofQuality::Low, 22), (DofQuality::Medium, 43), (DofQuality::High, 71)]
        {
            let k = kernel(quality);
            assert_eq!(k.len(), taps);
            assert_eq!(k[0], [0.0, 0.0], "the centre first");
            let length = |p: &[f32; 2]| (p[0] * p[0] + p[1] * p[1]).sqrt();
            assert!(k.iter().all(|p| length(p) <= 1.0 + 1e-5));
            assert!(k.iter().any(|p| (length(p) - 1.0).abs() < 1e-5), "out to the edge");
            let (sx, sy) = k.iter().fold((0.0, 0.0), |(x, y), p| (x + p[0], y + p[1]));
            assert!(sx.abs() < 1e-3 && sy.abs() < 1e-3, "balanced: {sx}, {sy}");
            // No two taps on top of each other.
            for (i, a) in k.iter().enumerate() {
                for b in &k[i + 1..] {
                    assert!(length(&[a[0] - b[0], a[1] - b[1]]) > 0.05);
                }
            }
        }
    }

    #[test]
    fn the_shaders_are_filled_in() {
        for quality in [DofQuality::Low, DofQuality::Medium, DofQuality::High] {
            let s = blur_source(quality);
            assert!(!s.contains("KERNEL_VALUES") && !s.contains("TAPS_COUNT"));
            assert!(s.matches("vec2(").count() >= kernel(quality).len());
        }
        for multisampled in [false, true] {
            let s = mesh_depth_source(multisampled);
            assert!(!s.contains("DEPTH_TYPE"));
            assert_eq!(s.contains("multisampled"), multisampled);
        }
    }

    #[test]
    fn the_shaders_and_pipelines_validate() {
        pollster::block_on(async {
            let instance = wgpu::Instance::new(
                wgpu::InstanceDescriptor::new_without_display_handle_from_env(),
            );
            let Ok(adapter) =
                instance.request_adapter(&wgpu::RequestAdapterOptions::default()).await
            else {
                eprintln!("No GPU adapter available: skipping the depth of field pipeline test");
                return;
            };
            let (device, _) =
                adapter.request_device(&wgpu::DeviceDescriptor::default()).await.unwrap();
            let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let (layout, _) = crate::create_texture_binding(&device);
            let stride = std::mem::size_of::<crate::SpriteInstance>() as u64;
            let _ = Dof::new(&device, &layout, &crate::SPRITE_ATTRS, stride);
            for quality in [DofQuality::Low, DofQuality::High] {
                let _ = Dof::blur_shader(&device, quality);
            }
            assert!(scope.pop().await.is_none(), "a depth of field shader or pipeline is invalid");
        });
    }
}

#[cfg(all(test, feature = "hooks"))]
mod tests {
    use super::*;
    use crate::*;

    /// Two cubes, near and far, over 2D stripes and a sprite.
    pub(crate) fn test_scene(r: &mut Renderer) {
        for i in 0..80 {
            let c = if i % 2 == 0 { Color::rgb8(230, 230, 230) } else { Color::rgb8(20, 30, 90) };
            r.rect(i as f32 * 8.0, 0.0, 8.0, 360.0, c);
        }
        let checker: Vec<u8> = (0..16)
            .flat_map(|i| if (i + i / 4) % 2 == 0 { [255, 200, 0, 255] } else { [0, 0, 0, 255] })
            .collect();
        let t = r.load_texture(&checker, 4, 4);
        r.sprite(t, [0.0, 0.0, 4.0, 4.0], 20.0, 20.0, 64.0, 64.0, false, Color::WHITE);
        let cube = r.load_mesh(&MeshData::cube(1.0));
        let unlit = r.create_material(&MeshMaterial {
            shader: MeshShader::Unlit,
            ..MeshMaterial::default()
        });
        r.set_camera3d(&Camera3D {
            eye: Vec3::new(0.0, 0.0, 5.0),
            target: Vec3::ZERO,
            ..Default::default()
        });
        let near = Mat4::translation(Vec3::new(-1.2, 0.0, 1.0)) * Mat4::rotation_y(0.5);
        r.draw_mesh(cube, unlit, &near, Color::rgb8(220, 40, 30));
        let far = Mat4::translation(Vec3::new(7.0, 0.0, -25.0)) * Mat4::scale(Vec3::ONE * 6.0);
        r.draw_mesh(cube, unlit, &far, Color::rgb8(40, 200, 60));
        r.set_lighting(Lighting { bloom: 0.3, bloom_threshold: 0.8, ..Lighting::default() });
    }

    pub(crate) fn render(
        size: (u32, u32),
        setup: impl FnOnce(&mut Renderer),
        draw: impl Fn(&mut Renderer),
    ) -> Option<Vec<u8>> {
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let mut r = match pollster::block_on(Renderer::headless(size, format)) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("No GPU adapter available ({e}): skipping a camera effects test");
                return None;
            }
        };
        let scope = r.device().push_error_scope(wgpu::ErrorFilter::Validation);
        setup(&mut r);
        draw(&mut r);
        r.present(Color::BLACK);
        assert!(pollster::block_on(scope.pop()).is_none(), "a validation error");
        r.read_offscreen()
    }

    /// Gaussian blur from 8 units, full by 20; near blur in front of 3.
    pub(crate) fn gaussian() -> DepthOfField {
        DepthOfField {
            mode: DofMode::Gaussian { start: 8.0, end: 20.0, near: Some((1.0, 3.0)) },
            max_radius: 6.0,
            ..DepthOfField::default()
        }
    }

    pub(crate) fn with_dof(dof: DepthOfField) -> CameraEffects {
        CameraEffects { depth_of_field: Some(dof), ..CameraEffects::default() }
    }

    /// Writes frames to look at into `REIGN_FX_DUMP`, as raw RGBA named
    /// `name-width-height.raw`.
    #[test]
    fn dump_frames() {
        let Ok(dir) = std::env::var("REIGN_FX_DUMP") else { return };
        let bokeh = DepthOfField {
            mode: DofMode::Bokeh { focus_distance: 4.0, aperture: 1.4, focal_length: 85.0 },
            max_radius: 10.0,
            quality: DofQuality::High,
            ..DepthOfField::default()
        };
        let near_blur = DepthOfField {
            mode: DofMode::Gaussian { start: 25.0, end: 40.0, near: Some((3.0, 10.0)) },
            ..gaussian()
        };
        let cases: Vec<(&str, bool, CameraEffects)> = vec![
            ("off", true, CameraEffects::default()),
            ("gaussian", true, with_dof(gaussian())),
            ("gaussian-noaa", false, with_dof(gaussian())),
            ("bokeh", true, with_dof(bokeh)),
            ("nearblur", true, with_dof(near_blur)),
        ];
        for (name, aa, effects) in cases {
            let size = (1280, 720);
            let Some(f) = render(
                size,
                |r| {
                    r.set_mesh_antialiasing(aa);
                    r.set_camera_effects(effects);
                },
                test_scene,
            ) else {
                return;
            };
            let path = std::path::Path::new(&dir).join(format!("{name}-{}-{}.raw", size.0, size.1));
            std::fs::write(path, f).unwrap();
        }
    }

    fn px(f: &[u8], width: u32, x: u32, y: u32) -> [i32; 3] {
        let i = ((y * width + x) * 4) as usize;
        [f[i], f[i + 1], f[i + 2]].map(i32::from)
    }

    /// The biggest step in `channel` between neighbours along row `y`
    /// from `x0` to `x1`.
    fn steepest(f: &[u8], width: u32, y: u32, x0: u32, x1: u32, channel: usize) -> i32 {
        (x0..x1)
            .map(|x| (px(f, width, x + 1, y)[channel] - px(f, width, x, y)[channel]).abs())
            .max()
            .unwrap()
    }

    /// How many pixels an edge along row `y` takes to go from the colour at
    /// `inside` to that at `outside` (in `channel`), counting those more
    /// than a tenth of the way and less than nine tenths.
    fn edge_width(
        f: &[u8],
        width: u32,
        y: u32,
        inside: u32,
        outside: u32,
        channel: usize,
    ) -> usize {
        let (a, b) = (px(f, width, inside, y)[channel], px(f, width, outside, y)[channel]);
        let (lo, hi) = (a.min(b), a.max(b));
        let margin = (hi - lo) / 10;
        let between = |x: u32| {
            let v = px(f, width, x, y)[channel];
            v > lo + margin && v < hi - margin
        };
        (inside.min(outside)..inside.max(outside)).filter(|&x| between(x)).count()
    }

    /// How much row `y` varies from `x0` to `x1` (all channels).
    fn spread(f: &[u8], width: u32, y: u32, x0: u32, x1: u32) -> i32 {
        let values: Vec<i32> = (x0..x1).map(|x| px(f, width, x, y).iter().sum()).collect();
        values.iter().max().unwrap() - values.iter().min().unwrap()
    }

    #[test]
    fn the_far_mesh_blurs_and_the_near_one_stays_sharp() {
        // At 1280x720 the near (red) cube's right edge is near x 554, the
        // far (green) one's left edge near x 716, both through y 360.
        for (aa, pixelated) in [(true, false), (false, false), (false, true)] {
            let draw = |effects: CameraEffects| {
                render(
                    (1280, 720),
                    |r| {
                        r.set_mesh_antialiasing(aa);
                        r.set_mesh_pixelated(pixelated);
                        r.set_camera_effects(effects);
                    },
                    test_scene,
                )
            };
            let (Some(off), Some(on)) =
                (draw(CameraEffects::default()), draw(with_dof(gaussian())))
            else {
                return;
            };
            let what = format!("antialiased {aa}, pixelated {pixelated}");
            // The far cube's edge: a steep step off, a gentle slope on.
            let (sharp, soft) =
                (steepest(&off, 1280, 360, 690, 740, 1), steepest(&on, 1280, 360, 690, 740, 1));
            assert!(sharp > 100 && soft < sharp / 3, "{what}: far edge {sharp} -> {soft}");
            // The near cube's edge as sharp as it was (in green: the cube
            // has little, the background a lot), and its middle as it was.
            let width = edge_width(&on, 1280, 360, 540, 570, 1);
            assert!(width <= 2, "{what}: near edge {width} pixels wide");
            assert!(edge_width(&on, 1280, 360, 730, 700, 0) > 4, "{what}: far edge soft");
            // (Only the bloom of the background over it differs a little.)
            let [a, b] = [px(&off, 1280, 450, 360), px(&on, 1280, 450, 360)];
            assert!((0..3).all(|i| (a[i] - b[i]).abs() <= 12), "{what}: {a:?} -> {b:?}");
            // The 2D stripes behind count as far: smoothed out.
            let (stripes, smoothed) =
                (spread(&off, 1280, 600, 200, 300), spread(&on, 1280, 600, 200, 300));
            assert!(smoothed < stripes / 2, "{what}: stripes {stripes} -> {smoothed}");
        }
    }

    #[test]
    fn everything_in_focus_leaves_the_frame_exactly_as_it_was() {
        for aa in [true, false] {
            let draw = |effects: Option<CameraEffects>| {
                render(
                    (640, 360),
                    |r| {
                        r.set_mesh_antialiasing(aa);
                        if let Some(effects) = effects {
                            r.set_camera_effects(effects);
                        }
                    },
                    test_scene,
                )
            };
            let all_sharp = DepthOfField {
                mode: DofMode::Gaussian { start: 1.0e7, end: 2.0e7, near: None },
                ..DepthOfField::default()
            };
            let (Some(never), Some(default), Some(sharp)) =
                (draw(None), draw(Some(CameraEffects::default())), draw(Some(with_dof(all_sharp))))
            else {
                return;
            };
            assert!(never == default, "default effects change nothing");
            assert!(never == sharp, "depth of field with nothing blurred changes nothing");
        }
    }

    /// A 2D scene: stripes on layer -2 behind a sprite on the focus layer,
    /// with depths of 30 and 10 when `depths`.
    fn layered(r: &mut Renderer, depths: bool) {
        let white = r.load_texture(&[255; 4], 1, 1);
        r.set_sprite_depth(depths.then_some(30.0));
        for i in 0..80 {
            let c = if i % 2 == 0 { Color::rgb8(230, 230, 230) } else { Color::rgb8(20, 30, 90) };
            r.sprite(white, [0.0, 0.0, 1.0, 1.0], i as f32 * 8.0, 0.0, 8.0, 360.0, false, c);
        }
        r.set_sprite_depth(depths.then_some(10.0));
        let red = Color::rgb8(220, 40, 30);
        r.sprite(white, [0.0, 0.0, 1.0, 1.0], 260.0, 140.0, 120.0, 80.0, false, red);
    }

    #[test]
    fn sprites_blur_by_their_layer_in_2d() {
        let dof = DepthOfField {
            mode: DofMode::Gaussian { start: 12.0, end: 24.0, near: None },
            ..DepthOfField::default()
        };
        let draw = |depths: bool, effects: CameraEffects| {
            render((640, 360), |r| r.set_camera_effects(effects), |r| layered(r, depths))
        };
        let (Some(off), Some(on), Some(unmarked)) = (
            draw(true, CameraEffects::default()),
            draw(true, with_dof(dof)),
            draw(false, CameraEffects::default()),
        ) else {
            return;
        };
        assert!(off == unmarked, "sprite depths alone change nothing");
        // The background layer's stripes smooth out...
        let (stripes, smoothed) = (spread(&off, 640, 60, 100, 200), spread(&on, 640, 60, 100, 200));
        assert!(smoothed < stripes / 2, "stripes {stripes} -> {smoothed}");
        // ...while the focus layer's sprite keeps its hard edges and colour.
        let width = edge_width(&on, 640, 180, 370, 392, 1);
        assert!(width <= 2, "focus layer edge {width} pixels wide");
        assert_eq!(px(&off, 640, 320, 180), px(&on, 640, 320, 180));
        if let Ok(dir) = std::env::var("REIGN_FX_DUMP") {
            let path = std::path::Path::new(&dir);
            std::fs::write(path.join("layers-off-640-360.raw"), &off).unwrap();
            std::fs::write(path.join("layers-on-640-360.raw"), &on).unwrap();
        }
    }

    #[test]
    fn colour_and_lens_effects_reach_a_2d_frame() {
        let draw = |effects: CameraEffects| {
            render((640, 360), |r| r.set_camera_effects(effects), |r| layered(r, false))
        };
        let Some(plain) = draw(CameraEffects::default()) else { return };
        let red_ratio = |f: &[u8]| {
            let [r, _, b] = px(f, 640, 80, 200);
            r as f32 / b.max(1) as f32
        };
        let effects = [
            ("aberration", CameraEffects { chromatic_aberration: 1.0, ..CameraEffects::default() }),
            (
                "white balance",
                CameraEffects {
                    white_balance: WhiteBalance { temperature: 60.0, tint: 0.0 },
                    ..CameraEffects::default()
                },
            ),
            (
                "tonemapping",
                CameraEffects { tonemapping: Tonemapping::Aces, ..CameraEffects::default() },
            ),
            (
                "distortion",
                CameraEffects {
                    lens_distortion: LensDistortion { intensity: 0.5, scale: 1.0 },
                    ..CameraEffects::default()
                },
            ),
        ];
        for (name, effects) in effects {
            let Some(f) = draw(effects) else { return };
            assert!(f != plain, "{name} changes the frame");
            // Each leaves the middle of the view about where it was.
            let [a, b] = [px(&plain, 640, 320, 180), px(&f, 640, 320, 180)];
            assert!((0..3).all(|i| (a[i] - b[i]).abs() < 60), "{name}: {a:?} -> {b:?}");
            if name == "white balance" {
                assert!(red_ratio(&f) > red_ratio(&plain) * 1.05, "warmer");
            }
            if name == "aberration" {
                // Fringes towards the edges, none in the middle.
                assert_eq!(px(&plain, 640, 320, 180), px(&f, 640, 320, 180));
                let fringed = (0..640).any(|x| px(&plain, 640, x, 20) != px(&f, 640, x, 20));
                assert!(fringed);
            }
            if let Ok(dir) = std::env::var("REIGN_FX_DUMP") {
                let file = format!("{}-640-360.raw", name.replace(' ', "_"));
                std::fs::write(std::path::Path::new(&dir).join(file), &f).unwrap();
            }
        }
    }
}
