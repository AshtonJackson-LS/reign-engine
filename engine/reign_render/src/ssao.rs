//! Screen-space ambient occlusion, like URP's Screen Space Ambient
//! Occlusion renderer feature: corners, creases and the ground round
//! objects darken where the meshes nearby shut out the light.
//!
//! It's worked out per run of meshes, from that run's own depth buffer
//! alone, between its opaque and transparent draws:
//!
//! 1. the run's opaque meshes are drawn, keeping their depth (and, with
//!    antialiasing, the multisampled colour, unresolved);
//! 2. [`Ssao::occlude`] reads the depth (its first sample, when
//!    multisampled) and, for each mesh pixel, tries [`SAMPLES`] points in
//!    the hemisphere over the surface (its normal comes from the depth of
//!    the pixels round it), counting the ones hidden behind something
//!    within the radius;
//! 3. that's blurred across then down, only between pixels at about the
//!    same distance, so it doesn't bleed over edges;
//! 4. the run's pass starts again over the same targets, the result is
//!    multiplied over its colour ([`Ssao::apply`]), and the transparent
//!    meshes are drawn over it, unshaded.
//!
//! Pixels with no mesh come back exactly as they were, so the 2D world
//! under a run isn't touched. Pixelated runs work at their own resolution.
//! Reflection probe captures don't use it.

use crate::math3d::{Mat4, Vec3};

/// Ambient occlusion's settings: see [`crate::Environment::ambient_occlusion`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AmbientOcclusion {
    /// How dark fully shut-in places get: 0 none, 1 black. Above 1 darkens
    /// partly shut-in places more.
    pub intensity: f32,
    /// How far round a point other surfaces shade it, in units.
    pub radius: f32,
}

impl Default for AmbientOcclusion {
    fn default() -> Self {
        AmbientOcclusion { intensity: 1.0, radius: 0.5 }
    }
}

/// Points tried per pixel.
pub const SAMPLES: usize = 12;

/// How many runs of meshes in a frame can have ambient occlusion; later ones
/// are drawn without it.
pub(crate) const MAX_RUNS: usize = 16;

/// How far from the camera ambient occlusion has faded out by, in units,
/// so distant (and fogged) surfaces aren't darkened by depth noise.
const FADE_DISTANCE: f32 = 100.0;

/// Each run's uniform lives this far apart, for dynamic offsets.
const STRIDE: u64 = 256;

const OCCLUSION_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg16Float;

/// The points tried round a pixel, in the space of its surface (z along
/// the normal), inside the unit hemisphere: spread evenly round by the
/// golden angle, leaning towards the normal (cosine-weighted), and closer
/// in for the first ones, so near creases count most.
pub fn kernel() -> [[f32; 3]; SAMPLES] {
    let golden = std::f32::consts::PI * (3.0 - 5f32.sqrt());
    std::array::from_fn(|i| {
        let t = (i as f32 + 0.5) / SAMPLES as f32;
        let (r, angle) = (t.sqrt(), i as f32 * golden);
        let z = (1.0 - t).sqrt();
        let length = 0.15 + 0.85 * t * t;
        [r * angle.cos() * length, r * angle.sin() * length, z * length]
    })
}

/// The occlusion shader for a depth buffer that is multisampled or not.
pub(crate) fn occlude_source(multisampled: bool) -> String {
    let values = kernel()
        .iter()
        .map(|[x, y, z]| format!("vec3({x:.6}, {y:.6}, {z:.6})"))
        .collect::<Vec<_>>()
        .join(", ");
    let depth = if multisampled { "texture_depth_multisampled_2d" } else { "texture_depth_2d" };
    crate::shaders::SSAO
        .replace("DEPTH_TYPE", depth)
        .replace("SAMPLES_COUNT", &SAMPLES.to_string())
        .replace("KERNEL_VALUES", &values)
}

/// Where one run is seen from and how its occlusion looks.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniform {
    inverse: [[f32; 4]; 4],
    view_projection: [[f32; 4]; 4],
    eye: [f32; 4],
    forward: [f32; 4],
    /// Radius, intensity, fade distance, unused.
    params: [f32; 4],
}

impl Uniform {
    /// `None` when the view can't be undone (a degenerate camera).
    fn new(view_projection: &Mat4, eye: Vec3, settings: AmbientOcclusion) -> Option<Uniform> {
        let (inverse, forward) = undo_view(view_projection)?;
        Some(Uniform {
            inverse: inverse.cols,
            view_projection: view_projection.cols,
            eye: [eye.x, eye.y, eye.z, 1.0],
            forward: [forward.x, forward.y, forward.z, 0.0],
            params: [settings.radius, settings.intensity, FADE_DISTANCE, 0.0],
        })
    }
}

/// A camera's view-projection undone, and the way it looks: what turns a
/// depth buffer back into points and their distance along the view (see
/// the `ahead` functions in the SSAO and depth of field shaders). `None`
/// for a degenerate camera.
pub(crate) fn undo_view(view_projection: &Mat4) -> Option<(Mat4, Vec3)> {
    let inverse = view_projection.inverse()?;
    // From the near plane's centre to the far plane's, which holds for
    // orthographic cameras too.
    let near = inverse.transform_point(Vec3::new(0.0, 0.0, 0.0));
    let far = inverse.transform_point(Vec3::new(0.0, 0.0, 1.0));
    Some((inverse, (far - near).normalize()))
}

/// The textures one target size uses, and the bind groups over them.
struct Targets {
    occlude: wgpu::BindGroup,
    /// Reads the raw occlusion, for the blur across.
    across: wgpu::BindGroup,
    /// Reads the blurred-across, for the blur down.
    down: wgpu::BindGroup,
    /// Reads the finished occlusion, to multiply over the meshes.
    apply: wgpu::BindGroup,
    raw: wgpu::TextureView,
    half_blurred: wgpu::TextureView,
}

/// The pipelines and targets; made the first time a run needs them.
pub(crate) struct Ssao {
    /// Indexed by whether the depth buffer is multisampled.
    occlude_layouts: [wgpu::BindGroupLayout; 2],
    occlude_pipelines: [wgpu::RenderPipeline; 2],
    texture_layout: wgpu::BindGroupLayout,
    blur_pipelines: [wgpu::RenderPipeline; 2],
    /// The multiply over the run's colour, for each sample count it's met.
    apply_pipelines: Vec<(u32, wgpu::RenderPipeline)>,
    uniforms: wgpu::Buffer,
    targets: Option<Targets>,
    format: wgpu::TextureFormat,
    depth_format: wgpu::TextureFormat,
}

// Each argument picks a separate part of the pipeline.
#[allow(clippy::too_many_arguments)]
pub(crate) fn fullscreen_pipeline(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::BindGroupLayout,
    shader: &wgpu::ShaderModule,
    entry: &str,
    target: wgpu::ColorTargetState,
    depth: Option<wgpu::DepthStencilState>,
    samples: u32,
) -> wgpu::RenderPipeline {
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: &[Some(layout)],
        ..Default::default()
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            targets: &[Some(target)],
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: depth,
        multisample: wgpu::MultisampleState { count: samples, ..Default::default() },
        multiview_mask: None,
        cache: None,
    })
}

pub(crate) fn plain_target(format: wgpu::TextureFormat) -> wgpu::ColorTargetState {
    wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL }
}

impl Ssao {
    /// `format` and `depth_format` are the run's colour and depth targets'.
    pub(crate) fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        depth_format: wgpu::TextureFormat,
    ) -> Ssao {
        let occlude_layout = |multisampled| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("ssao occlude layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: true,
                            min_binding_size: wgpu::BufferSize::new(
                                std::mem::size_of::<Uniform>() as u64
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
        let occlude_layouts = [occlude_layout(false), occlude_layout(true)];
        let occlude_pipelines = [false, true].map(|multisampled| {
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("ssao occlude shader"),
                source: wgpu::ShaderSource::Wgsl(occlude_source(multisampled).into()),
            });
            fullscreen_pipeline(
                device,
                "ssao occlude pipeline",
                &occlude_layouts[usize::from(multisampled)],
                &shader,
                "fs_occlude",
                plain_target(OCCLUSION_FORMAT),
                None,
                1,
            )
        });
        let texture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ssao texture layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let blur = Self::blur_shader(device);
        let blur_pipelines = ["fs_blur_x", "fs_blur_y"].map(|entry| {
            fullscreen_pipeline(
                device,
                "ssao blur pipeline",
                &texture_layout,
                &blur,
                entry,
                plain_target(OCCLUSION_FORMAT),
                None,
                1,
            )
        });
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ssao uniforms"),
            size: STRIDE * MAX_RUNS as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Ssao {
            occlude_layouts,
            occlude_pipelines,
            texture_layout,
            blur_pipelines,
            apply_pipelines: Vec::new(),
            uniforms,
            targets: None,
            format,
            depth_format,
        }
    }

    fn blur_shader(device: &wgpu::Device) -> wgpu::ShaderModule {
        device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ssao blur shader"),
            source: wgpu::ShaderSource::Wgsl(crate::shaders::SSAO_BLUR.into()),
        })
    }

    /// Drops the targets, which hold the old depth buffer: for when the
    /// run's depth buffer is made again (a resize, antialiasing or
    /// pixelation turned on or off).
    pub(crate) fn forget_targets(&mut self) {
        self.targets = None;
    }

    fn make_targets(
        &mut self,
        device: &wgpu::Device,
        depth: &wgpu::TextureView,
        (width, height): (u32, u32),
        multisampled: bool,
    ) {
        if self.targets.is_none() {
            let texture = |label| {
                device
                    .create_texture(&wgpu::TextureDescriptor {
                        label: Some(label),
                        size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: OCCLUSION_FORMAT,
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                            | wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                    })
                    .create_view(&wgpu::TextureViewDescriptor::default())
            };
            let raw = texture("ssao occlusion");
            let half_blurred = texture("ssao occlusion, blurred across");
            let reads = |view: &wgpu::TextureView| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("ssao texture bind group"),
                    layout: &self.texture_layout,
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(view),
                    }],
                })
            };
            let occlude = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("ssao occlude bind group"),
                layout: &self.occlude_layouts[usize::from(multisampled)],
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &self.uniforms,
                            offset: 0,
                            size: wgpu::BufferSize::new(std::mem::size_of::<Uniform>() as u64),
                        }),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(depth),
                    },
                ],
            });
            let (across, down) = (reads(&raw), reads(&half_blurred));
            // The blur down writes back into `raw`, which is then applied.
            let apply = reads(&raw);
            self.targets = Some(Targets { occlude, across, down, apply, raw, half_blurred });
        }
    }

    /// Works out the occlusion of run number `run` (below [`MAX_RUNS`]),
    /// seen through `view_projection` from `eye`, from its `depth` buffer
    /// (`size` pixels, multisampled or not), and blurs it, ready for
    /// [`Ssao::apply`]. False (and nothing done) if the camera can't be
    /// undone.
    // Each argument is a separate thing the pass needs.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn occlude(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        depth: &wgpu::TextureView,
        size: (u32, u32),
        multisampled: bool,
        run: usize,
        view_projection: &Mat4,
        eye: Vec3,
        settings: AmbientOcclusion,
    ) -> bool {
        let Some(uniform) = Uniform::new(view_projection, eye, settings) else { return false };
        if run >= MAX_RUNS {
            return false;
        }
        let offset = run as u64 * STRIDE;
        queue.write_buffer(&self.uniforms, offset, bytemuck::bytes_of(&uniform));
        self.make_targets(device, depth, size, multisampled);
        let Some(targets) = &self.targets else { return false };
        let pipeline = &self.occlude_pipelines[usize::from(multisampled)];
        let blur = &self.blur_pipelines;
        let pass = |encoder: &mut wgpu::CommandEncoder,
                    label,
                    target: &wgpu::TextureView,
                    pipeline: &wgpu::RenderPipeline,
                    group: &wgpu::BindGroup,
                    offsets: &[u32]| {
            let mut pass = crate::begin_pass_linear(encoder, target, None, label);
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, offsets);
            pass.draw(0..3, 0..1);
        };
        pass(encoder, "ssao occlude", &targets.raw, pipeline, &targets.occlude, &[offset as u32]);
        pass(encoder, "ssao blur across", &targets.half_blurred, &blur[0], &targets.across, &[]);
        pass(encoder, "ssao blur down", &targets.raw, &blur[1], &targets.down, &[]);
        true
    }

    /// Multiplies the occlusion [`Ssao::occlude`] worked out over `pass`,
    /// the run's pass started again, with `samples` per pixel.
    pub(crate) fn apply(
        &mut self,
        device: &wgpu::Device,
        pass: &mut wgpu::RenderPass,
        samples: u32,
    ) {
        self.apply_pipeline(device, samples);
        let Some((_, pipeline)) = self.apply_pipelines.iter().find(|(s, _)| *s == samples) else {
            return;
        };
        let Some(targets) = &self.targets else { return };
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &targets.apply, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Makes the multiply for `samples` per pixel, if it isn't made yet.
    fn apply_pipeline(&mut self, device: &wgpu::Device, samples: u32) {
        if !self.apply_pipelines.iter().any(|(s, _)| *s == samples) {
            let multiply = wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: wgpu::BlendFactor::Src,
                operation: wgpu::BlendOperation::Add,
            };
            let target = wgpu::ColorTargetState {
                format: self.format,
                blend: Some(wgpu::BlendState { color: multiply, alpha: multiply }),
                write_mask: wgpu::ColorWrites::COLOR,
            };
            let depth = wgpu::DepthStencilState {
                format: self.depth_format,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: Default::default(),
                bias: Default::default(),
            };
            let shader = Self::blur_shader(device);
            let pipeline = fullscreen_pipeline(
                device,
                "ssao apply pipeline",
                &self.texture_layout,
                &shader,
                "fs_apply",
                target,
                Some(depth),
                samples,
            );
            self.apply_pipelines.push((samples, pipeline));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kernel_fills_the_hemisphere_over_the_surface_nearest_first() {
        let k = kernel();
        let length = |p: [f32; 3]| (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
        for (i, p) in k.iter().enumerate() {
            assert!(length(*p) <= 1.0 + 1e-5, "inside the unit sphere: {p:?}");
            // Never flat along the surface, which would shade flat ground.
            assert!(p[2] > 0.1 * length(*p), "above the surface: {p:?}");
            if i > 0 {
                assert!(length(*p) > length(k[i - 1]), "further out each time");
            }
        }
        // Spread all the way round: they roughly balance out.
        let (sx, sy) = k.iter().fold((0.0, 0.0), |(x, y), p| (x + p[0], y + p[1]));
        assert!(sx.abs() < 0.5 && sy.abs() < 0.5, "lopsided: {sx}, {sy}");
        let quadrants: std::collections::BTreeSet<_> =
            k.iter().map(|p| (p[0] >= 0.0, p[1] >= 0.0)).collect();
        assert_eq!(quadrants.len(), 4, "every way round");
    }

    #[test]
    fn the_shader_is_filled_in_for_both_kinds_of_depth() {
        for multisampled in [false, true] {
            let source = occlude_source(multisampled);
            assert!(!source.contains("KERNEL_VALUES") && !source.contains("SAMPLES_COUNT"));
            assert_eq!(source.contains("multisampled"), multisampled);
            assert!(source.matches("vec3(").count() >= SAMPLES);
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
                eprintln!("No GPU adapter available: skipping the SSAO pipeline test");
                return;
            };
            let (device, _) =
                adapter.request_device(&wgpu::DeviceDescriptor::default()).await.unwrap();
            let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let format = wgpu::TextureFormat::Rgba16Float;
            let mut ssao = Ssao::new(&device, format, wgpu::TextureFormat::Depth32Float);
            for samples in [1, crate::MSAA_SAMPLES] {
                ssao.apply_pipeline(&device, samples);
            }
            assert!(scope.pop().await.is_none(), "an SSAO shader or pipeline is invalid");
        });
    }

    #[test]
    fn the_view_is_undone_and_its_forward_found() {
        let camera = crate::Camera3D {
            eye: Vec3::new(0.0, 3.0, 6.0),
            target: Vec3::ZERO,
            ..Default::default()
        };
        let vp = camera.view_projection(crate::VIEW_ASPECT);
        let u = Uniform::new(&vp, camera.eye, AmbientOcclusion::default()).unwrap();
        let ahead = (camera.target - camera.eye).normalize();
        let f = Vec3::new(u.forward[0], u.forward[1], u.forward[2]);
        assert!((f - ahead).length() < 1e-3, "{f:?} vs {ahead:?}");
        let inverse = Mat4 { cols: u.inverse };
        let p = Vec3::new(0.3, 0.5, -0.2);
        let back = inverse.transform_point(vp.transform_point(p));
        assert!((back - p).length() < 1e-3, "{back:?}");
    }
}
