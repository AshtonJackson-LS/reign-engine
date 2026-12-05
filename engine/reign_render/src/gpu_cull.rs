//! GPU-driven culling: the drawing half of the resident drawer.
//!
//! Every frame's opaque mesh instances are culled on the GPU, once per view
//! (the camera, then each shadow map), by a compute shader that copies the
//! instances each view sees into a buffer of their own and counts them into
//! that view's indirect draw arguments. A draw is then one
//! `draw_indexed_indirect` per mesh and material however many of its
//! instances are culled, and the CPU never looks at an instance's bounds.
//!
//! The camera's view is also culled by occlusion, in two phases against a
//! hierarchical depth buffer (Hi-Z: each mip the farthest depth of the four
//! texels under it):
//!
//! 1. Instances hidden behind last frame's depth, seen from last frame's
//!    camera, wait; the rest are drawn.
//! 2. The Hi-Z is rebuilt from what phase 1 drew, and the instances that
//!    waited are tested again from this frame's camera: those that turn out
//!    to be in sight are drawn too.
//!
//! Phase 1 only guesses, so a guess that's wrong costs a little time, never
//! a missing object: nothing hidden in phase 2 can be in sight (with
//! antialiasing, to within a pixel's samples: see [`seed_shader`]).
//!
//! The Hi-Z is half the depth buffer's size, each texel the farthest of two
//! by two pixels, and instances are tested by their world boxes (within
//! their spheres), so tall or flat ones (trees, walls) aren't kept in view
//! by the empty corners of a sphere round them.

use crate::math3d::{Mat4, Vec3};

/// How many views one frame culls for: the camera's two phases, the sun's
/// cascades and spot lights' shadow maps.
pub(crate) const MAX_VIEWS: usize = 2 + crate::mesh::MAX_CASCADES + crate::mesh::LIGHT_SHADOW_MAPS;
/// Bytes between views in the uniform buffer: the dynamic offset alignment.
const VIEW_STRIDE: u64 = 256;
/// Bytes per instance ([`crate::mesh::MeshInstance`]).
const INSTANCE_SIZE: u64 = 144;
/// Bytes per indirect draw.
const ARGS_SIZE: u64 = 20;
/// No draw: the instance isn't culled on the GPU (transparent, or none).
pub(crate) const NO_DRAW: u32 = u32::MAX;

/// What a view culls by, as the shader reads it.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuView {
    /// Left, right, bottom, top, near, far: normalised, inside positive.
    planes: [[f32; 4]; 6],
    /// What the Hi-Z test projects with.
    view_projection: [[f32; 4]; 4],
    /// Near plane tested; shadow casters only; Hi-Z mode (0 none, 1 phase
    /// one, 2 phase two); the camera's index, or `u32::MAX` for any.
    flags: [u32; 4],
    /// This view's slot, the instances, the draws, the Hi-Z's mips.
    counts: [u32; 4],
    /// The Hi-Z's full size in pixels.
    hiz: [f32; 4],
    _pad: [f32; 4],
}

/// How a view is culled.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ViewSpec {
    pub view_projection: Mat4,
    pub near: bool,
    pub casters_only: bool,
    /// 0 none, 1 phase one, 2 phase two.
    pub hiz: u32,
    pub camera: u32,
    /// The view the Hi-Z test projects with, when not `view_projection`.
    pub hiz_view: Option<Mat4>,
    /// Smaller bounding spheres are skipped (shadow casters too small to
    /// show in the map).
    pub min_radius: f32,
}

/// The six frustum planes of a view-projection, normalised.
fn planes(vp: &Mat4) -> [[f32; 4]; 6] {
    let row = |i: usize| {
        let c = &vp.cols;
        [c[0][i], c[1][i], c[2][i], c[3][i]]
    };
    let (r0, r1, r2, r3) = (row(0), row(1), row(2), row(3));
    let add =
        |a: [f32; 4], b: [f32; 4], k: f32| std::array::from_fn::<f32, 4, _>(|i| a[i] + b[i] * k);
    [
        add(r3, r0, 1.0),
        add(r3, r0, -1.0),
        add(r3, r1, 1.0),
        add(r3, r1, -1.0),
        r2,
        add(r3, r2, -1.0),
    ]
    .map(|p| {
        let len = Vec3::new(p[0], p[1], p[2]).length();
        if len > 0.0 { p.map(|v| v / len) } else { [0.0, 0.0, 0.0, 1.0] }
    })
}

/// The hierarchical depth buffer.
struct Hiz {
    /// Kept alive with its views.
    _texture: wgpu::Texture,
    /// All mips, for the cull shader.
    all: wgpu::TextureView,
    /// One view per mip, to write.
    mips: Vec<wgpu::TextureView>,
    /// The depth it covers, in its first mip's texels (half the depth
    /// buffer's pixels); its texture is padded past that.
    size: (u32, u32),
    texture_size: (u32, u32),
    /// Each mip's reduce bind group (reading the one above it).
    reduce_groups: Vec<wgpu::BindGroup>,
}

pub(crate) struct GpuCull {
    cull_layout: wgpu::BindGroupLayout,
    cull_pipeline: wgpu::ComputePipeline,
    seed_layout: wgpu::BindGroupLayout,
    seed_ms_layout: wgpu::BindGroupLayout,
    seed_pipeline: wgpu::ComputePipeline,
    seed_ms_pipeline: wgpu::ComputePipeline,
    reduce_layout: wgpu::BindGroupLayout,
    reduce_pipeline: wgpu::ComputePipeline,
    /// Stands in for the Hi-Z before there is one.
    blank: wgpu::TextureView,
    spheres: wgpu::Buffer,
    /// Each instance's world box, half its size (zero: only the sphere).
    boxes: wgpu::Buffer,
    draw_of: wgpu::Buffer,
    starts: wgpu::Buffer,
    retest: wgpu::Buffer,
    pub(crate) args: wgpu::Buffer,
    pub(crate) dst: wgpu::Buffer,
    views: wgpu::Buffer,
    instance_capacity: usize,
    draw_capacity: usize,
    dst_capacity: u64,
    hiz: Option<Hiz>,
    group: Option<wgpu::BindGroup>,
    /// The bind group was made with this Hi-Z (true) or the blank.
    group_hiz: bool,
    /// This frame: on, instances, draws, how many views are in use, and
    /// each draw's index by its first instance.
    pub(crate) active: bool,
    n: u32,
    d: u32,
    views_used: u32,
    draw_ids: Vec<u32>,
    /// Which slot each shadow map's view is in (sun cascades first).
    shadow_slots: [Option<u32>; MAX_VIEWS],
    /// The run whose depth the Hi-Z is built from this frame, if any.
    pub(crate) hiz_run: Option<u32>,
    /// The camera's view-projection this frame, and the one the Hi-Z now
    /// holds depth for (`None` before there is one).
    camera_vp: Option<Mat4>,
    hiz_vp: Option<Mat4>,
    /// Turned off by `REIGN_OCCLUSION=0`.
    pub(crate) occlusion: bool,
}

fn storage_entry(binding: u32, read_only: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn texture_entry(
    binding: u32,
    sample_type: wgpu::TextureSampleType,
    multisampled: bool,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Texture {
            sample_type,
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled,
        },
        count: None,
    }
}

fn storage_texture_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::StorageTexture {
            access: wgpu::StorageTextureAccess::WriteOnly,
            format: wgpu::TextureFormat::R32Float,
            view_dimension: wgpu::TextureViewDimension::D2,
        },
        count: None,
    }
}

fn buffer(
    device: &wgpu::Device,
    label: &str,
    size: u64,
    usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: size.max(16),
        usage: usage | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    layout: &wgpu::BindGroupLayout,
    entry: &str,
) -> wgpu::ComputePipeline {
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(entry),
        bind_group_layouts: &[Some(layout)],
        ..Default::default()
    });
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(entry),
        layout: Some(&pipeline_layout),
        module,
        entry_point: Some(entry),
        compilation_options: Default::default(),
        cache: None,
    })
}

impl GpuCull {
    /// `None` when the device can't draw indirectly from any instance.
    pub(crate) fn new(device: &wgpu::Device) -> Option<GpuCull> {
        if !device.features().contains(wgpu::Features::INDIRECT_FIRST_INSTANCE) {
            log::info!("GPU culling off: the device can't start indirect draws at an instance");
            return None;
        }
        if std::env::var("REIGN_GPU_CULLING").is_ok_and(|v| v == "0") {
            log::info!("GPU culling off (REIGN_GPU_CULLING=0)");
            return None;
        }
        let module = |label: &str, source: &str| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            })
        };
        let (cull, seed, seed_ms, reduce) = (
            module("gpu cull", SHADER),
            module("hiz seed", &seed_shader(false)),
            module("hiz seed (multisampled)", &seed_shader(true)),
            module("hiz reduce", REDUCE),
        );
        let float = wgpu::TextureSampleType::Float { filterable: false };
        let cull_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("cull layout"),
            entries: &[
                storage_entry(0, true),
                storage_entry(1, true),
                storage_entry(2, true),
                storage_entry(3, true),
                storage_entry(4, false),
                storage_entry(5, false),
                storage_entry(6, false),
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(
                            std::mem::size_of::<GpuView>() as u64
                        ),
                    },
                    count: None,
                },
                texture_entry(8, float, false),
                storage_entry(9, true),
            ],
        });
        let seed_layout = |label, multisampled| {
            let mut entries = vec![texture_entry(0, wgpu::TextureSampleType::Depth, multisampled)];
            entries.extend((1..=SEED_LEVELS).map(storage_texture_entry));
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some(label),
                entries: &entries,
            })
        };
        let seed_ms_layout = seed_layout("hiz seed layout (multisampled)", true);
        let seed_layout = seed_layout("hiz seed layout", false);
        let reduce_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("hiz reduce layout"),
            entries: &[texture_entry(0, float, false), storage_texture_entry(1)],
        });
        let blank = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("hiz blank"),
                size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R32Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor::default());
        use wgpu::BufferUsages as U;
        Some(GpuCull {
            cull_pipeline: pipeline(device, &cull, &cull_layout, "cull"),
            seed_pipeline: pipeline(device, &seed, &seed_layout, "seed"),
            seed_ms_pipeline: pipeline(device, &seed_ms, &seed_ms_layout, "seed"),
            reduce_pipeline: pipeline(device, &reduce, &reduce_layout, "reduce"),
            cull_layout,
            seed_layout,
            seed_ms_layout,
            reduce_layout,
            blank,
            spheres: buffer(device, "cull spheres", 16, U::STORAGE),
            boxes: buffer(device, "cull boxes", 16, U::STORAGE),
            draw_of: buffer(device, "cull draw of", 16, U::STORAGE),
            starts: buffer(device, "cull starts", 16, U::STORAGE),
            retest: buffer(device, "cull retest", 16, U::STORAGE),
            args: buffer(device, "cull args", ARGS_SIZE, U::STORAGE | U::INDIRECT | U::COPY_SRC),
            dst: buffer(device, "culled instances", INSTANCE_SIZE, U::STORAGE | U::VERTEX),
            views: buffer(device, "cull views", VIEW_STRIDE * MAX_VIEWS as u64, U::UNIFORM),
            instance_capacity: 0,
            draw_capacity: 0,
            dst_capacity: 0,
            hiz: None,
            group: None,
            group_hiz: false,
            active: false,
            n: 0,
            d: 0,
            views_used: 0,
            draw_ids: Vec::new(),
            shadow_slots: [None; MAX_VIEWS],
            hiz_run: None,
            camera_vp: None,
            hiz_vp: None,
            occlusion: !std::env::var("REIGN_OCCLUSION").is_ok_and(|v| v == "0"),
        })
    }

    /// Reads back how many instances each view slot drew last frame (camera
    /// phase one, phase two, then each shadow map), waiting for the GPU:
    /// for benchmarks and tests.
    pub(crate) fn read_counts(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> Vec<u64> {
        if !self.active {
            return Vec::new();
        }
        let size = u64::from(self.views_used) * u64::from(self.d) * ARGS_SIZE;
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("cull counts readback"),
            size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(&self.args, 0, &staging, 0, size);
        queue.submit([encoder.finish()]);
        staging.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let Ok(data) = staging.slice(..).get_mapped_range() else { return Vec::new() };
        let words: &[u32] = bytemuck::cast_slice(&data);
        (0..self.views_used as usize)
            .map(|v| {
                (0..self.d as usize)
                    .map(|d| u64::from(words[(v * self.d as usize + d) * 5 + 1]))
                    .sum()
            })
            .collect()
    }

    /// This frame's draw index for a draw starting at instance `start`.
    pub(crate) fn draw_id(&self, start: u32) -> Option<u32> {
        let id = *self.draw_ids.get(start as usize)?;
        (id != NO_DRAW).then_some(id)
    }

    /// Where a draw's indirect arguments are for a view slot.
    pub(crate) fn args_offset(&self, slot: u32, draw: u32) -> u64 {
        (u64::from(slot) * u64::from(self.d) + u64::from(draw)) * ARGS_SIZE
    }

    /// The view slot of shadow map `map` (sun cascades, then spot lights).
    pub(crate) fn shadow_slot(&self, map: usize) -> Option<u32> {
        self.shadow_slots.get(map).copied().flatten()
    }

    /// Sets this frame up and culls the camera's phase one and every shadow
    /// map. `instances` is the frame's instance buffer, `spheres` each
    /// instance's world bounds, `draws` each GPU-culled draw as (first
    /// instance, end, first index, index count), `camera` the view to cull
    /// for and `shadows` each shadow map's view-projection by map index.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn begin_frame(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        instances: &wgpu::Buffer,
        spheres: &[[f32; 4]],
        boxes: &[[f32; 4]],
        draws: &[(u32, u32, u32, u32)],
        camera: Option<(Mat4, u32)>,
        shadows: &[(usize, Mat4, f32)],
        hiz_run: Option<u32>,
    ) {
        self.active = false;
        self.hiz_run = None;
        let n = spheres.len();
        if n == 0 || draws.is_empty() {
            return;
        }
        let views = 2 + shadows.len();
        let dst_size = (views * n) as u64 * INSTANCE_SIZE;
        if dst_size > device.limits().max_storage_buffer_binding_size {
            return;
        }
        use wgpu::BufferUsages as U;
        if n > self.instance_capacity {
            self.instance_capacity = n.next_power_of_two();
            let c = self.instance_capacity as u64;
            self.spheres = buffer(device, "cull spheres", c * 16, U::STORAGE);
            self.boxes = buffer(device, "cull boxes", c * 16, U::STORAGE);
            self.draw_of = buffer(device, "cull draw of", c * 4, U::STORAGE);
            self.retest = buffer(device, "cull retest", c * 4, U::STORAGE);
            self.group = None;
        }
        if draws.len() * MAX_VIEWS > self.draw_capacity {
            self.draw_capacity = (draws.len() * MAX_VIEWS).next_power_of_two();
            let c = self.draw_capacity as u64;
            self.starts = buffer(device, "cull starts", c * 4, U::STORAGE);
            self.args =
                buffer(device, "cull args", c * ARGS_SIZE, U::STORAGE | U::INDIRECT | U::COPY_SRC);
            self.group = None;
        }
        if dst_size > self.dst_capacity {
            self.dst_capacity =
                dst_size.next_power_of_two().min(device.limits().max_storage_buffer_binding_size);
            self.dst =
                buffer(device, "culled instances", self.dst_capacity, U::STORAGE | U::VERTEX);
            self.group = None;
        }
        // Each instance's draw, and each draw's arguments in every view.
        self.draw_ids.clear();
        self.draw_ids.resize(n, NO_DRAW);
        let mut starts = Vec::with_capacity(draws.len());
        for (id, &(start, end, _, _)) in draws.iter().enumerate() {
            for i in start..end {
                if let Some(d) = self.draw_ids.get_mut(i as usize) {
                    *d = id as u32;
                }
            }
            starts.push(start);
        }
        self.n = n as u32;
        self.d = draws.len() as u32;
        let mut args: Vec<u32> = Vec::with_capacity(views * draws.len() * 5);
        for v in 0..views as u32 {
            for &(start, _, first_index, count) in draws {
                args.extend([count, 0, first_index, 0, v * self.n + start]);
            }
        }
        queue.write_buffer(&self.spheres, 0, bytemuck::cast_slice(spheres));
        if boxes.len() == n {
            queue.write_buffer(&self.boxes, 0, bytemuck::cast_slice(boxes));
        } else {
            queue.write_buffer(&self.boxes, 0, &vec![0; n * 16]);
        }
        queue.write_buffer(&self.draw_of, 0, bytemuck::cast_slice(&self.draw_ids));
        queue.write_buffer(&self.starts, 0, bytemuck::cast_slice(&starts));
        queue.write_buffer(&self.args, 0, bytemuck::cast_slice(&args));

        // The views: the camera's two phases, then each shadow map.
        let hiz_mips = self.hiz.as_ref().map_or(0, |h| h.mips.len() as u32);
        let hiz_size = self.hiz.as_ref().map_or((0, 0), |h| h.size);
        let occlusion = self.occlusion && hiz_run.is_some();
        let mut specs: Vec<Option<ViewSpec>> = vec![None; views];
        if let Some((vp, camera)) = camera {
            // Phase one tests last frame's depth from last frame's camera.
            let phase_one = occlusion && self.hiz_vp.is_some();
            specs[0] = Some(ViewSpec {
                view_projection: vp,
                near: true,
                casters_only: false,
                hiz: if phase_one { 1 } else { 0 },
                camera,
                hiz_view: self.hiz_vp,
                min_radius: 0.0,
            });
            specs[1] = Some(ViewSpec {
                view_projection: vp,
                near: true,
                casters_only: false,
                hiz: 2,
                camera,
                hiz_view: None,
                min_radius: 0.0,
            });
            self.camera_vp = Some(vp);
        }
        self.shadow_slots = [None; MAX_VIEWS];
        for (k, &(map, vp, min_radius)) in shadows.iter().enumerate() {
            let slot = 2 + k;
            self.shadow_slots[map] = Some(slot as u32);
            specs[slot] = Some(ViewSpec {
                view_projection: vp,
                near: false,
                casters_only: true,
                hiz: 0,
                camera: u32::MAX,
                hiz_view: None,
                min_radius,
            });
        }
        let mut bytes = vec![0u8; VIEW_STRIDE as usize * views];
        for (slot, spec) in specs.iter().enumerate() {
            let Some(s) = spec else { continue };
            let gpu = GpuView {
                planes: planes(&s.view_projection),
                view_projection: s.hiz_view.unwrap_or(s.view_projection).cols,
                flags: [u32::from(s.near), u32::from(s.casters_only), s.hiz, s.camera],
                counts: [slot as u32, self.n, self.d, hiz_mips],
                hiz: [hiz_size.0 as f32, hiz_size.1 as f32, s.min_radius, 0.0],
                _pad: [0.0; 4],
            };
            let at = slot * VIEW_STRIDE as usize;
            bytes[at..at + std::mem::size_of::<GpuView>()]
                .copy_from_slice(bytemuck::bytes_of(&gpu));
        }
        queue.write_buffer(&self.views, 0, &bytes);
        self.views_used = views as u32;
        self.active = true;
        self.hiz_run = if occlusion && camera.is_some() { hiz_run } else { None };
        if !occlusion {
            self.hiz_vp = None;
        }

        self.bind(device, instances);
        let mut slots: Vec<u32> = Vec::new();
        if camera.is_some() {
            slots.push(0);
        }
        slots.extend((0..shadows.len()).map(|k| 2 + k as u32));
        self.dispatch(encoder, &slots);
    }

    fn bind(&mut self, device: &wgpu::Device, instances: &wgpu::Buffer) {
        // The instance buffer may have grown since: always made again when
        // it isn't the one bound (cheap next to a frame).
        let hiz = self.hiz.is_some();
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("cull bind group"),
            layout: &self.cull_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: instances.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: self.spheres.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 9, resource: self.boxes.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: self.draw_of.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: self.starts.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 4, resource: self.args.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 5, resource: self.dst.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 6, resource: self.retest.as_entire_binding() },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &self.views,
                        offset: 0,
                        size: wgpu::BufferSize::new(std::mem::size_of::<GpuView>() as u64),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 8,
                    resource: wgpu::BindingResource::TextureView(
                        self.hiz.as_ref().map_or(&self.blank, |h| &h.all),
                    ),
                },
            ],
        });
        self.group = Some(group);
        self.group_hiz = hiz;
    }

    fn dispatch(&self, encoder: &mut wgpu::CommandEncoder, slots: &[u32]) {
        let Some(group) = &self.group else { return };
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("cull"),
            timestamp_writes: crate::timing::compute("cull"),
        });
        pass.set_pipeline(&self.cull_pipeline);
        for &slot in slots {
            pass.set_bind_group(0, group, &[slot * VIEW_STRIDE as u32]);
            pass.dispatch_workgroups(self.n.div_ceil(64), 1, 1);
        }
    }

    /// Phase two: builds the Hi-Z from `depth` (the run phase one drew into,
    /// `size` pixels) and culls the instances phase one left waiting.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn phase_two(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        instances: &wgpu::Buffer,
        depth: &wgpu::TextureView,
        size: (u32, u32),
        multisampled: bool,
    ) {
        if !self.active || self.hiz_run.is_none() {
            return;
        }
        // Half the depth's size: a quarter of the work to build, and as good
        // a test (an instance's texels are picked to cover a few at most).
        let size = hiz_size(size);
        let rebuilt = self.hiz.as_ref().is_none_or(|h| h.size != size);
        if rebuilt {
            self.hiz = Some(self.make_hiz(device, size));
            self.hiz_vp = None;
        }
        // Without a Hi-Z bound yet, the views were written as if there were
        // none: bind it now and phase two tests against it.
        if rebuilt || !self.group_hiz {
            self.bind(device, instances);
        }
        self.update_phase_two(queue, size);
        let Some(hiz) = &self.hiz else { return };
        let seed = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("hiz seed"),
            layout: if multisampled { &self.seed_ms_layout } else { &self.seed_layout },
            entries: &std::iter::once(wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(depth),
            })
            .chain((0..SEED_LEVELS).map(|level| wgpu::BindGroupEntry {
                binding: level + 1,
                resource: wgpu::BindingResource::TextureView(&hiz.mips[level as usize]),
            }))
            .collect::<Vec<_>>(),
        });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("hiz"),
                timestamp_writes: crate::timing::compute("hiz"),
            });
            pass.set_pipeline(if multisampled {
                &self.seed_ms_pipeline
            } else {
                &self.seed_pipeline
            });
            pass.set_bind_group(0, &seed, &[]);
            let (width, height) = hiz.texture_size;
            pass.dispatch_workgroups(width / TILE, height / TILE, 1);
            pass.set_pipeline(&self.reduce_pipeline);
            for (level, group) in (SEED_LEVELS..).zip(&hiz.reduce_groups) {
                let w = (width >> level).max(1);
                let h = (height >> level).max(1);
                pass.set_bind_group(0, group, &[]);
                pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
            }
        }
        // The views were written before the Hi-Z's size was known: phase
        // two's needs its mips and size.
        self.dispatch(encoder, &[1]);
        self.hiz_vp = self.camera_vp;
    }

    /// Writes phase two's view again with the Hi-Z's size (queue writes
    /// land before the frame's commands run).
    fn update_phase_two(&self, queue: &wgpu::Queue, size: (u32, u32)) {
        let Some(vp) = self.camera_vp else { return };
        if !self.active {
            return;
        }
        let mips = self.hiz.as_ref().map_or(0, |h| h.mips.len() as u32);
        let camera = 0;
        let gpu = GpuView {
            planes: planes(&vp),
            view_projection: vp.cols,
            flags: [1, 0, 2, camera],
            counts: [1, self.n, self.d, mips],
            hiz: [size.0 as f32, size.1 as f32, 0.0, 0.0],
            _pad: [0.0; 4],
        };
        queue.write_buffer(&self.views, VIEW_STRIDE, bytemuck::bytes_of(&gpu));
    }

    fn make_hiz(&self, device: &wgpu::Device, size: (u32, u32)) -> Hiz {
        let texture_size = (size.0.next_multiple_of(TILE), size.1.next_multiple_of(TILE));
        let levels = hiz_mips(texture_size);
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("hiz"),
            size: wgpu::Extent3d {
                width: texture_size.0,
                height: texture_size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: levels,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let all = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mips: Vec<wgpu::TextureView> = (0..levels)
            .map(|level| {
                texture.create_view(&wgpu::TextureViewDescriptor {
                    label: Some("hiz mip"),
                    base_mip_level: level,
                    mip_level_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        let reduce_groups = (SEED_LEVELS as usize..levels as usize)
            .map(|level| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("hiz reduce"),
                    layout: &self.reduce_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&mips[level - 1]),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&mips[level]),
                        },
                    ],
                })
            })
            .collect();
        Hiz { _texture: texture, all, mips, size, texture_size, reduce_groups }
    }
}

/// The Hi-Z's size for a depth buffer `size` pixels: half, rounded up, so
/// each of its texels is the farthest of two by two pixels.
fn hiz_size(size: (u32, u32)) -> (u32, u32) {
    (size.0.div_ceil(2).max(1), size.1.div_ceil(2).max(1))
}

fn hiz_mips(size: (u32, u32)) -> u32 {
    32 - size.0.max(size.1).max(1).leading_zeros()
}

const SHADER: &str = r#"
struct Inst { v: array<vec4<f32>, 9> };

struct View {
    planes: array<vec4<f32>, 6>,
    vp: mat4x4<f32>,
    flags: vec4<u32>,
    counts: vec4<u32>,
    hiz: vec4<f32>,
    pad: vec4<f32>,
};

@group(0) @binding(0) var<storage, read> src: array<Inst>;
@group(0) @binding(1) var<storage, read> spheres: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read> draw_of: array<u32>;
@group(0) @binding(3) var<storage, read> starts: array<u32>;
@group(0) @binding(4) var<storage, read_write> args: array<atomic<u32>>;
@group(0) @binding(5) var<storage, read_write> dst: array<Inst>;
@group(0) @binding(6) var<storage, read_write> retest: array<u32>;
@group(0) @binding(7) var<uniform> view: View;
@group(0) @binding(8) var hiz: texture_2d<f32>;
@group(0) @binding(9) var<storage, read> boxes: array<vec4<f32>>;

// Half the size of the tightest box known round an instance: its own,
// within the cube round its sphere.
fn half_size(s: vec4<f32>, b: vec4<f32>) -> vec3<f32> {
    if b.x <= 0.0 && b.y <= 0.0 && b.z <= 0.0 {
        return vec3(s.w);
    }
    return min(b.xyz, vec3(s.w));
}

// Whether a box (centre, half size) is wholly behind the Hi-Z, seen
// through view.vp.
fn occluded(centre: vec3<f32>, h: vec3<f32>) -> bool {
    let mips = view.counts.w;
    if mips == 0u {
        return false;
    }
    var lo = vec2(1e9);
    var hi = vec2(-1e9);
    var nearest = 1e9;
    for (var k = 0u; k < 8u; k++) {
        let corner = centre + vec3(
            select(-h.x, h.x, (k & 1u) != 0u),
            select(-h.y, h.y, (k & 2u) != 0u),
            select(-h.z, h.z, (k & 4u) != 0u),
        );
        let clip = view.vp * vec4(corner, 1.0);
        // Crossing the camera's plane: can't tell, so it's in sight.
        if clip.w <= 1e-4 {
            return false;
        }
        let ndc = clip.xyz / clip.w;
        let uv = vec2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
        lo = min(lo, uv);
        hi = max(hi, uv);
        nearest = min(nearest, ndc.z);
    }
    if nearest <= 0.0 {
        return false;
    }
    lo = clamp(lo, vec2(0.0), vec2(1.0));
    hi = clamp(hi, vec2(0.0), vec2(1.0));
    let full = view.hiz.xy;
    let span = (hi - lo) * full;
    let level = min(u32(max(ceil(log2(max(max(span.x, span.y), 1.0))), 0.0)), mips - 1u);
    let dims = vec2<i32>(textureDimensions(hiz, level));
    let a = clamp(vec2<i32>(lo * full) >> vec2(level), vec2(0), dims - 1);
    let b = clamp(vec2<i32>(hi * full) >> vec2(level), vec2(0), dims - 1);
    var farthest = 0.0;
    for (var y = a.y; y <= b.y; y++) {
        for (var x = a.x; x <= b.x; x++) {
            farthest = max(farthest, textureLoad(hiz, vec2(x, y), i32(level)).r);
        }
    }
    return nearest > farthest;
}

@compute @workgroup_size(64)
fn cull(@builtin(global_invocation_id) g: vec3<u32>) {
    let i = g.x;
    let n = view.counts.y;
    if i >= n {
        return;
    }
    let mode = view.flags.z;
    // The camera's first phase starts every instance's flag afresh.
    if view.counts.x == 0u {
        retest[i] = 0u;
    }
    let d = draw_of[i];
    if d == 0xffffffffu {
        return;
    }
    let inst = src[i];
    if view.flags.w != 0xffffffffu && u32(inst.v[4].w) != view.flags.w {
        return;
    }
    if view.flags.y == 1u && inst.v[5].w == 0.0 {
        return;
    }
    // Shadow-only casters are never seen by cameras.
    if view.flags.y == 0u && inst.v[5].w > 1.5 {
        return;
    }
    let s = spheres[i];
    if s.w < view.hiz.z {
        return;
    }
    let known = s.w < 1e30;
    let h = half_size(s, boxes[i]);
    if known {
        for (var p = 0u; p < 6u; p++) {
            if p == 4u && view.flags.x == 0u {
                continue;
            }
            let plane = view.planes[p];
            // Wholly outside: the box's reach towards the plane, or the
            // sphere's, whichever is shorter, falls short of it.
            let reach = min(s.w, dot(abs(plane.xyz), h));
            if dot(plane.xyz, s.xyz) + plane.w < -reach {
                return;
            }
        }
    }
    if mode == 1u {
        if known && occluded(s.xyz, h) {
            retest[i] = 1u;
            return;
        }
    } else if mode == 2u {
        if retest[i] == 0u || (known && occluded(s.xyz, h)) {
            return;
        }
    }
    let slot = view.counts.x;
    let at = (slot * view.counts.z + d) * 5u + 1u;
    let k = atomicAdd(&args[at], 1u);
    dst[slot * n + starts[d] + k] = inst;
}

"#;

/// How many of the Hi-Z's mips its seed writes at once, from tiles of 16
/// by 16 texels in workgroup memory (as many as a shader can write: four
/// storage textures); the reduce passes make the rest.
const SEED_LEVELS: u32 = 4;
/// The seed's tile: the Hi-Z's texture is a multiple of this on each side
/// (padded with the nearest depth, which a farthest-of never picks), so
/// its tiles halve exactly.
const TILE: u32 = 16;

/// The seed: each texel the farthest depth of the two by two pixels under
/// it, then each of the next three mips from the workgroup's tile.
///
/// Multisampled, it reads each pixel's first sample only: all four cost
/// more than the culling saves. An object that only peeks out from behind
/// an edge by less than a pixel can then be culled, which costs at most
/// part of that edge pixel's smoothing.
fn seed_shader(multisampled: bool) -> String {
    let ty = if multisampled { "texture_depth_multisampled_2d" } else { "texture_depth_2d" };
    SEED.replace("DEPTH_TYPE", ty)
}

const SEED: &str = r#"
@group(0) @binding(0) var depth: DEPTH_TYPE;
@group(0) @binding(1) var mip0: texture_storage_2d<r32float, write>;
@group(0) @binding(2) var mip1: texture_storage_2d<r32float, write>;
@group(0) @binding(3) var mip2: texture_storage_2d<r32float, write>;
@group(0) @binding(4) var mip3: texture_storage_2d<r32float, write>;

var<workgroup> tile: array<f32, 256>;

@compute @workgroup_size(16, 16)
fn seed(
    @builtin(global_invocation_id) g: vec3<u32>,
    @builtin(local_invocation_id) l: vec3<u32>,
    @builtin(workgroup_id) w: vec3<u32>,
) {
    let last = vec2<i32>(textureDimensions(depth)) - 1;
    let at = vec2<i32>(g.xy) * 2;
    // Past the depth's edge (the texture's padding): nearest, never picked.
    var d = 0.0;
    if all(at <= last) {
        for (var k = 0; k < 4; k++) {
            let p = min(at + vec2(k & 1, k >> 1u), last);
            d = max(d, textureLoad(depth, p, 0));
        }
    }
    textureStore(mip0, g.xy, vec4(d, 0.0, 0.0, 0.0));
    tile[l.y * 16u + l.x] = d;
    workgroupBarrier();
    for (var level = 1u; level < 4u; level++) {
        let n = 16u >> level;
        let inside = l.x < n && l.y < n;
        var v = 0.0;
        if inside {
            let i = l.y * 32u + l.x * 2u;
            v = max(max(tile[i], tile[i + 1u]), max(tile[i + 16u], tile[i + 17u]));
        }
        workgroupBarrier();
        if inside {
            tile[l.y * 16u + l.x] = v;
            let to = w.xy * n + l.xy;
            switch level {
                case 1u: { textureStore(mip1, to, vec4(v, 0.0, 0.0, 0.0)); }
                case 2u: { textureStore(mip2, to, vec4(v, 0.0, 0.0, 0.0)); }
                default: { textureStore(mip3, to, vec4(v, 0.0, 0.0, 0.0)); }
            }
        }
        workgroupBarrier();
    }
}
"#;

const REDUCE: &str = r#"
@group(0) @binding(0) var above: texture_2d<f32>;
@group(0) @binding(1) var level0: texture_storage_2d<r32float, write>;


// Each texel the farthest of those it covers in the mip above: two by two,
// or three where an odd size leaves a last row or column over.
@compute @workgroup_size(8, 8)
fn reduce(@builtin(global_invocation_id) g: vec3<u32>) {
    let dims = textureDimensions(level0);
    if g.x >= dims.x || g.y >= dims.y {
        return;
    }
    let src = vec2<i32>(textureDimensions(above));
    let lo = vec2<i32>(g.xy) * 2;
    var hi = min(lo + 1, src - 1);
    if g.x == dims.x - 1u {
        hi.x = src.x - 1;
    }
    if g.y == dims.y - 1u {
        hi.y = src.y - 1;
    }
    var d = 0.0;
    for (var y = lo.y; y <= hi.y; y++) {
        for (var x = lo.x; x <= hi.x; x++) {
            d = max(d, textureLoad(above, vec2(x, y), 0).r);
        }
    }
    textureStore(level0, g.xy, vec4(d, 0.0, 0.0, 0.0));
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn validate(source: &str) {
        use wgpu::naga;
        let module = naga::front::wgsl::parse_str(source).expect("the shader parses");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("the shader is valid");
    }

    #[test]
    fn the_shaders_are_valid() {
        validate(SHADER);
        validate(&seed_shader(false));
        validate(&seed_shader(true));
        validate(REDUCE);
    }

    #[test]
    fn the_hiz_is_half_the_depth_and_padded_to_whole_tiles() {
        assert_eq!(hiz_size((1920, 1080)), (960, 540));
        assert_eq!(hiz_size((1281, 721)), (641, 361));
        assert_eq!(hiz_size((1, 1)), (1, 1));
        // Its seed's mips halve exactly; there are always enough for it.
        for size in [(960_u32, 540_u32), (641, 361), (1, 1)] {
            let padded = (size.0.next_multiple_of(TILE), size.1.next_multiple_of(TILE));
            assert!(hiz_mips(padded) >= SEED_LEVELS, "{size:?}");
        }
    }
}
