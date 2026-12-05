//! Mipmaps for mesh textures: smaller and smaller copies of a texture, each
//! half the size of the last, so a texture seen small or at a glancing
//! angle is sampled from a level that suits it instead of shimmering.
//! Made on the GPU from the texture's own pixels, filtered in linear light
//! (sRGB textures are blended as colours, data textures as data).

use std::collections::HashMap;

/// Makes mipmapped copies of textures.
pub(crate) struct MipMaker {
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    /// One per texture format.
    pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
}

/// How many levels a full chain has for a texture this big.
pub(crate) fn level_count((width, height): (u32, u32)) -> u32 {
    32 - width.max(height).max(1).leading_zeros()
}

impl MipMaker {
    pub fn new(device: &wgpu::Device) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mipmap layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("mipmap sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        MipMaker { layout, sampler, pipelines: HashMap::new() }
    }

    /// A copy of `source` (`size` texels, one level) with every mip level,
    /// as a view of all of them.
    pub fn make(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        source: &wgpu::Texture,
    ) -> wgpu::TextureView {
        let format = source.format();
        let size = (source.width(), source.height());
        let levels = level_count(size);
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("mipmapped texture"),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: levels,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let mut encoder = device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("mipmaps") });
        encoder.copy_texture_to_texture(
            source.as_image_copy(),
            texture.as_image_copy(),
            wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
        );
        let pipeline = self
            .pipelines
            .entry(format)
            .or_insert_with(|| create_pipeline(device, &self.layout, format));
        let level = |i: u32| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                base_mip_level: i,
                mip_level_count: Some(1),
                ..Default::default()
            })
        };
        for i in 1..levels {
            let (from, to) = (level(i - 1), level(i));
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("mipmap level"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&from),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            });
            let mut pass = crate::begin_pass_linear(&mut encoder, &to, None, "mipmap level");
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        queue.submit([encoder.finish()]);
        texture.create_view(&wgpu::TextureViewDescriptor::default())
    }
}

impl MipMaker {
    /// Fills mip levels 1.. of layers `layers` of `texture` from each
    /// layer's level 0, recorded into `encoder` (so after whatever drew
    /// level 0 in it). The texture must be renderable and sampleable.
    pub fn generate(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        layers: std::ops::Range<u32>,
    ) {
        let format = texture.format();
        let pipeline = self
            .pipelines
            .entry(format)
            .or_insert_with(|| create_pipeline(device, &self.layout, format));
        let view = |layer: u32, level: u32| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_mip_level: level,
                mip_level_count: Some(1),
                base_array_layer: layer,
                array_layer_count: Some(1),
                ..Default::default()
            })
        };
        for layer in layers {
            for level in 1..texture.mip_level_count() {
                let (from, to) = (view(layer, level - 1), view(layer, level));
                let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("mipmap level"),
                    layout: &self.layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&from),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&self.sampler),
                        },
                    ],
                });
                let mut pass = crate::begin_pass_linear(encoder, &to, None, "mipmap level");
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &bind_group, &[]);
                pass.draw(0..3, 0..1);
            }
        }
    }
}

fn create_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("mipmap shader"),
        source: wgpu::ShaderSource::Wgsl(crate::shaders::MIPMAP.into()),
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("mipmap layout"),
        bind_group_layouts: &[Some(layout)],
        ..Default::default()
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("mipmap pipeline"),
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
    fn a_full_chain_goes_down_to_one_texel() {
        assert_eq!(level_count((1, 1)), 1);
        assert_eq!(level_count((2, 2)), 2);
        assert_eq!(level_count((256, 64)), 9);
        assert_eq!(level_count((300, 5)), 9);
    }
}
