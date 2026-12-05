//! Prefiltered reflections, like URP's reflection probes and skybox: mip
//! level `k` of a prefiltered environment holds what a surface with
//! perceptual roughness `k / (levels - 1)` reflects (GGX), so the Lit
//! shader reads one level instead of blurring by guesswork. Made on the GPU
//! from a box-mipmapped source: a probe's six cube faces, or a panorama.

/// Where a prefiltered environment's light comes from.
pub(crate) enum Source<'a> {
    /// Six layers of a cube from `first_layer`, faces in the probe order.
    Cube { view: &'a wgpu::TextureView, first_layer: u32 },
    /// An equirectangular panorama.
    Panorama(&'a wgpu::TextureView),
}

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    a: [f32; 4],
    source: [f32; 4],
}

/// One uniform per draw, each in its own 256-byte slot.
const SLOT: u64 = 256;

pub(crate) struct Prefilter {
    layout: wgpu::BindGroupLayout,
    /// Wraps round a panorama's sides.
    sampler: wgpu::Sampler,
    /// Stays on a cube face.
    clamped: wgpu::Sampler,
    pipelines: std::collections::HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    /// Bound in place of whichever source isn't used.
    empty_cube: wgpu::TextureView,
    empty_flat: wgpu::TextureView,
}

/// The GGX alpha for mip level `level` of `levels`: perceptual roughness
/// `level / (levels - 1)`, squared (URP's convention).
pub(crate) fn level_alpha(level: u32, levels: u32) -> f32 {
    let perceptual = level as f32 / (levels.max(2) - 1) as f32;
    (perceptual * perceptual).max(0.002)
}

impl Prefilter {
    pub fn new(device: &wgpu::Device) -> Self {
        let texture = |binding, dimension| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: dimension,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("prefilter layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(
                            std::mem::size_of::<Params>() as u64
                        ),
                    },
                    count: None,
                },
                texture(1, wgpu::TextureViewDimension::D2Array),
                texture(2, wgpu::TextureViewDimension::D2),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("prefilter sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let clamped = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("prefilter cube sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let empty = |dimension| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("prefilter stand-in"),
                    size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba16Float,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(dimension),
                    ..Default::default()
                })
        };
        Prefilter {
            layout,
            sampler,
            clamped,
            pipelines: std::collections::HashMap::new(),
            empty_cube: empty(wgpu::TextureViewDimension::D2Array),
            empty_flat: empty(wgpu::TextureViewDimension::D2),
        }
    }

    /// Fills every mip level of layers `layers` of `target` (one per face
    /// for a cube, one for a panorama) from `source`, which is `size` texels
    /// at its top level with `levels` levels, recorded into `encoder`.
    #[allow(clippy::too_many_arguments)]
    pub fn run(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        source: Source,
        size: (u32, u32),
        levels: u32,
        target: &wgpu::Texture,
        layers: std::ops::Range<u32>,
    ) {
        let format = target.format();
        if !self.pipelines.contains_key(&format) {
            let pipeline = create_pipeline(device, &self.layout, format);
            self.pipelines.insert(format, pipeline);
        }
        let target_levels = target.mip_level_count();
        let (cube, first_layer, view) = match source {
            Source::Cube { view, first_layer } => (true, first_layer, view),
            Source::Panorama(view) => (false, 0, view),
        };
        // Every draw's parameters, written into the buffer up front.
        let mut draws = Vec::new();
        for (face, layer) in layers.clone().enumerate() {
            for level in 0..target_levels {
                draws.push((
                    layer,
                    level,
                    Params {
                        a: [
                            level_alpha(level, target_levels),
                            if cube { 1.0 } else { 0.0 },
                            face as f32,
                            0.0,
                        ],
                        source: [size.0 as f32, size.1 as f32, levels as f32, first_layer as f32],
                    },
                ));
            }
        }
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("prefilter parameters"),
            size: SLOT * draws.len().max(1) as u64,
            usage: wgpu::BufferUsages::UNIFORM,
            mapped_at_creation: true,
        });
        let mut bytes = vec![0u8; (SLOT * draws.len().max(1) as u64) as usize];
        for (i, (_, _, params)) in draws.iter().enumerate() {
            let at = i * SLOT as usize;
            bytes[at..at + std::mem::size_of::<Params>()]
                .copy_from_slice(bytemuck::bytes_of(params));
        }
        buffer
            .slice(..)
            .get_mapped_range_mut()
            .expect("a new mapped buffer")
            .copy_from_slice(&bytes);
        buffer.unmap();
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("prefilter bind group"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &buffer,
                        offset: 0,
                        size: wgpu::BufferSize::new(std::mem::size_of::<Params>() as u64),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(if cube {
                        view
                    } else {
                        &self.empty_cube
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(if cube {
                        &self.empty_flat
                    } else {
                        view
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(if cube {
                        &self.clamped
                    } else {
                        &self.sampler
                    }),
                },
            ],
        });
        let pipeline = &self.pipelines[&format];
        for (i, (layer, level, _)) in draws.iter().enumerate() {
            let view = target.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_mip_level: *level,
                mip_level_count: Some(1),
                base_array_layer: *layer,
                array_layer_count: Some(1),
                ..Default::default()
            });
            let mut pass = crate::begin_pass_linear(encoder, &view, None, "prefilter level");
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &bind_group, &[(i as u64 * SLOT) as u32]);
            pass.draw(0..3, 0..1);
        }
    }
}

fn create_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("prefilter shader"),
        source: wgpu::ShaderSource::Wgsl(crate::shaders::PREFILTER_GGX.into()),
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("prefilter layout"),
        bind_group_layouts: &[Some(layout)],
        ..Default::default()
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("prefilter pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_go_from_a_mirror_to_fully_rough() {
        assert!(level_alpha(0, 8) <= 0.002);
        assert!((level_alpha(7, 8) - 1.0).abs() < 1e-6);
        // Perceptual roughness is even across the levels; alpha is its square.
        assert!((level_alpha(4, 9) - 0.25).abs() < 1e-6);
    }
}
