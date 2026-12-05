//! Decals, like URP's Decal Projector: a material projected through a box
//! onto the opaque meshes already drawn in a run (bullet holes, blood,
//! cracks, puddles, graffiti, road markings, footprints).
//!
//! They're screen-space deferred decals in a forward renderer. After a
//! run's opaque meshes (and before its ambient occlusion, ocean and
//! transparent meshes), each decal's box is drawn, its back faces only and
//! with no depth test, so it covers every pixel whose surface could be
//! inside it, even with the camera inside the box. For each pixel the
//! fragment shader (reading an antialiased depth's first sample, as the
//! other passes that read it do; shading each sample broke on Windows):
//!
//! - reads the run's depth and works out where the surface is in the
//!   world, and from the nearer of its neighbours either side, the
//!   surface's normal and how far one pixel reaches in the decal's image
//!   (so the image is sampled at the right mip level, with no seams at
//!   silhouettes);
//! - drops anything outside the box, so a decal never bleeds onto what's
//!   behind or in front of it;
//! - fades it near the box's two ends along its depth, where surfaces
//!   turn away from the projector (see [`angle_fade`]; no stretching down
//!   the sides of things) and out towards its draw distance;
//! - shades the decal's own colour and normal map (bent onto the
//!   surface's normal) as a Lit mesh is shaded there: the sun through its
//!   shadows and the clouds, the clustered point and spot lights (or the
//!   decal's own nearest eight, seen by another camera), the environment,
//!   then the fog; and blends that over the lit surface.
//!
//! There's no G-buffer, so the surface's own albedo and normal map are
//! lost under the decal: an opaque decal replaces the surface. Decals land
//! on every opaque mesh in their box, never on transparent ones, the
//! ocean, or in reflection probes' captures.
//!
//! Every decal of a frame is one storage buffer; a run draws its own,
//! lowest `sort_order` first and those sharing a material in one
//! instanced draw. Decals out of their camera's view or past their draw
//! distance are dropped when queued, and a run without decals draws
//! exactly as before.

use crate::color::Color;
use crate::math3d::{Mat4, Vec3};
use crate::mesh::MaterialId;

/// The most decals in a frame; more are dropped.
pub const MAX_DECALS: usize = 4096;
/// Where along its depth a decal starts fading out towards each end of
/// its box, as a share of the half depth.
pub const DECAL_EDGE_FADE: f32 = 0.8;
/// How much of `fade_angle` a surface can turn away and keep the whole
/// decal; it fades out over the rest.
const ANGLE_FULL: f32 = 0.7;

/// A decal queued with [`crate::Renderer::decal3d`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Decal {
    /// A cube one unit across round the origin, to the world: it projects
    /// along the box's -z, the image's u along +x and up along +y.
    pub model: Mat4,
    /// Its base map and colour, normal map, smoothness, metallic and
    /// emission (with tiling and offset); alpha clip if set.
    pub material: MaterialId,
    /// Multiplies the material's colour and alpha.
    pub tint: Color,
    /// 0 to 1.
    pub opacity: f32,
    /// Surfaces turned this many degrees (or more) from facing the
    /// projector get none of it; it fades in over the last 30% of that.
    pub fade_angle: f32,
    /// Not drawn this far from the camera; it fades out over the last
    /// tenth. 0 is any distance.
    pub draw_distance: f32,
    /// Higher draws over lower.
    pub sort_order: i32,
}

impl Default for Decal {
    fn default() -> Self {
        Decal {
            model: Mat4::IDENTITY,
            material: MaterialId(0),
            tint: Color::WHITE,
            opacity: 1.0,
            fade_angle: 70.0,
            draw_distance: 0.0,
            sort_order: 0,
        }
    }
}

/// A point in the world in a decal's box: inside when every coordinate is
/// within ±0.5. `inverse` is the inverse of [`Decal::model`].
pub fn box_point(inverse: &Mat4, world: Vec3) -> Vec3 {
    inverse.transform_point(world)
}

/// Whether a point in a box's own space is inside it.
pub fn inside(local: Vec3) -> bool {
    local.x.abs() <= 0.5 && local.y.abs() <= 0.5 && local.z.abs() <= 0.5
}

/// Where a point in a box's own space lands in the decal's image: u along
/// +x, v down from +y (an image's top row at the box's top).
pub fn projected_uv(local: Vec3) -> [f32; 2] {
    [local.x + 0.5, 0.5 - local.y]
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The cosines of where a decal's angle fade ends (nothing past it) and
/// starts (all of it inside), for `fade_angle` degrees.
pub fn angle_range(fade_angle: f32) -> (f32, f32) {
    let end = fade_angle.clamp(1.0, 180.0);
    let cos_end = end.to_radians().cos();
    let cos_start = (end * ANGLE_FULL).to_radians().cos().max(cos_end + 1e-4);
    (cos_end, cos_start)
}

/// How much of a decal a surface gets for how it's turned: `facing` is
/// the cosine between its normal and the way back to the projector (the
/// box's +z). As `decal_angle` in the shader.
pub fn angle_fade(facing: f32, fade_angle: f32) -> f32 {
    let (cos_end, cos_start) = angle_range(fade_angle);
    smoothstep(cos_end, cos_start, facing)
}

/// How much of a decal is left at `z` along its box's depth (±0.5 at the
/// ends). As `decal_edge` in the shader.
pub fn edge_fade(z: f32) -> f32 {
    1.0 - smoothstep(0.5 * DECAL_EDGE_FADE, 0.5, z.abs())
}

/// How much of a decal is left `distance` from the camera, for its draw
/// distance (0: always all).
pub fn distance_fade(distance: f32, draw_distance: f32) -> f32 {
    if draw_distance <= 0.0 {
        return 1.0;
    }
    1.0 - smoothstep(draw_distance * 0.9, draw_distance, distance)
}

/// The sphere round a decal's box: its centre and radius.
pub fn bounds(model: &Mat4) -> (Vec3, f32) {
    let centre = model.transform_point(Vec3::ZERO);
    let diagonal = [Vec3::X, Vec3::Y, Vec3::Z]
        .map(|a| model.transform_vector(a).dot(model.transform_vector(a)))
        .into_iter()
        .sum::<f32>()
        .sqrt();
    (centre, diagonal * 0.5)
}

/// Whether a decal is worth drawing for a camera at `eye` seeing through
/// `view_projection`: some of it showing, its box in view and within its
/// draw distance.
pub fn in_view(decal: &Decal, view_projection: &Mat4, eye: Vec3) -> bool {
    if decal.opacity <= 0.0 || decal.tint.a <= 0.0 || decal.model.inverse().is_none() {
        return false;
    }
    let (centre, radius) = bounds(&decal.model);
    if decal.draw_distance > 0.0 && (centre - eye).length() - radius > decal.draw_distance {
        return false;
    }
    crate::mesh::sphere_in_view(view_projection, centre, radius)
}

/// A decal waiting for its run: the camera it's seen through and the run.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Queued {
    pub decal: Decal,
    pub camera: u32,
    pub run: u32,
}

/// Puts decals in drawing order (by run, then `sort_order`, then
/// material, keeping the queue's order otherwise) and lists each stretch
/// of one run and material: one draw each.
pub(crate) fn order(decals: &mut [Queued]) -> Vec<(u32, MaterialId, std::ops::Range<u32>)> {
    decals.sort_by_key(|q| (q.run, q.decal.sort_order, q.decal.material.0));
    let mut batches: Vec<(u32, MaterialId, std::ops::Range<u32>)> = Vec::new();
    for (i, q) in decals.iter().enumerate() {
        let i = i as u32;
        match batches.last_mut() {
            Some((run, material, range))
                if *run == q.run && *material == q.decal.material && range.end == i =>
            {
                range.end = i + 1;
            }
            _ => batches.push((q.run, q.decal.material, i..i + 1)),
        }
    }
    batches
}

/// One decal as the `DECAL` shader reads it.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct GpuDecal {
    model: [[f32; 4]; 4],
    inverse: [[f32; 4]; 4],
    /// Linear tint, and its alpha times the opacity.
    color: [f32; 4],
    /// Cosines where the angle fade ends and starts, the draw distance,
    /// the camera.
    params: [f32; 4],
    /// Its own nearest lights, as a mesh instance lists them.
    lights: [u32; 4],
}

impl GpuDecal {
    pub(crate) fn new(q: &Queued, lights: [u32; 4]) -> GpuDecal {
        let d = &q.decal;
        let inverse = d.model.inverse().unwrap_or(Mat4::IDENTITY);
        let tint = d.tint.to_linear();
        let (cos_end, cos_start) = angle_range(d.fade_angle);
        GpuDecal {
            model: d.model.cols,
            inverse: inverse.cols,
            color: [tint[0], tint[1], tint[2], tint[3] * d.opacity.clamp(0.0, 1.0)],
            params: [cos_end, cos_start, d.draw_distance.max(0.0), q.camera as f32],
            lights,
        }
    }
}

/// The decal shader: the mesh shader (frame and material bindings,
/// shading, fog) and the decal code, reading depth single or multisampled.
pub(crate) fn decal_shader(multisampled: bool) -> String {
    let (depth, sample) = if multisampled {
        ("texture_depth_multisampled_2d", "0")
    } else {
        ("texture_depth_2d", "0")
    };
    format!(
        "{}{}",
        crate::mesh::mesh_shader(),
        crate::shaders::DECAL.replace("DECAL_DEPTH_TYPE", depth).replace("DECAL_SAMPLE", sample)
    )
}

/// One sample count's pipeline and the bindings it reads.
struct Pipeline {
    samples: u32,
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
}

/// The decals' GPU side: made the first frame with a decal.
pub(crate) struct DecalPass {
    buffer: wgpu::Buffer,
    capacity: usize,
    views: wgpu::Buffer,
    pipelines: Vec<Pipeline>,
}

impl DecalPass {
    pub(crate) fn new(device: &wgpu::Device) -> DecalPass {
        DecalPass {
            buffer: decal_buffer(device, 64),
            capacity: 64,
            views: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("decal views"),
                size: (crate::mesh::MAX_CAMERAS_3D * 64) as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            pipelines: Vec::new(),
        }
    }

    /// This frame's decals, in drawing order, and each camera's inverse
    /// view-projection.
    pub(crate) fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        decals: &[GpuDecal],
        inverses: &[[[f32; 4]; 4]],
    ) {
        if decals.len() > self.capacity {
            self.capacity = decals.len().next_power_of_two();
            self.buffer = decal_buffer(device, self.capacity);
        }
        queue.write_buffer(&self.buffer, 0, bytemuck::cast_slice(decals));
        let count = inverses.len().min(crate::mesh::MAX_CAMERAS_3D);
        queue.write_buffer(&self.views, 0, bytemuck::cast_slice(&inverses[..count]));
    }

    /// Makes the pipeline for `samples` a pixel, if it isn't made yet.
    pub(crate) fn prepare(
        &mut self,
        device: &wgpu::Device,
        frame_layout: &wgpu::BindGroupLayout,
        material_layout: &wgpu::BindGroupLayout,
        format: wgpu::TextureFormat,
        samples: u32,
    ) {
        if self.pipelines.iter().any(|p| p.samples == samples) {
            return;
        }
        let multisampled = samples > 1;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("decal layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled,
                    },
                    count: None,
                },
            ],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("decal shader"),
            source: wgpu::ShaderSource::Wgsl(decal_shader(multisampled).into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("decal pipeline layout"),
            bind_group_layouts: &[Some(frame_layout), Some(material_layout), Some(&layout)],
            ..Default::default()
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("decal pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_decal"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_decal"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    // Over the colour; the target's alpha (a pixelated
                    // run's coverage) is kept.
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::SrcAlpha,
                            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                            operation: wgpu::BlendOperation::Add,
                        },
                        alpha: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::Zero,
                            dst_factor: wgpu::BlendFactor::One,
                            operation: wgpu::BlendOperation::Add,
                        },
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            // The box's back faces: every pixel it could touch, the camera
            // inside it or not.
            primitive: wgpu::PrimitiveState {
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: Some(wgpu::Face::Front),
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState { count: samples, ..Default::default() },
            multiview_mask: None,
            cache: None,
        });
        self.pipelines.push(Pipeline { samples, layout, pipeline });
    }

    /// The decals' own bindings, reading `depth`, and the pipeline for
    /// `samples` (made by [`DecalPass::prepare`]).
    pub(crate) fn bind(
        &self,
        device: &wgpu::Device,
        samples: u32,
        depth: &wgpu::TextureView,
    ) -> Option<(&wgpu::RenderPipeline, wgpu::BindGroup)> {
        let p = self.pipelines.iter().find(|p| p.samples == samples)?;
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("decal bind group"),
            layout: &p.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 1, resource: self.buffer.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: self.views.as_entire_binding() },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(depth),
                },
            ],
        });
        Some((&p.pipeline, group))
    }
}

fn decal_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("decals"),
        size: (capacity * std::mem::size_of::<GpuDecal>()) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    /// A decal 2 across, 1 deep, lying on the floor at (3, 0, -1) looking
    /// straight down, turned a quarter round y.
    fn floor_decal() -> Mat4 {
        Mat4::translation(Vec3::new(3.0, 0.0, -1.0))
            * Mat4::rotation_y(std::f32::consts::FRAC_PI_2)
            * Mat4::rotation_x(-std::f32::consts::FRAC_PI_2)
            * Mat4::scale(Vec3::new(2.0, 2.0, 1.0))
    }

    #[test]
    fn points_project_through_the_box_into_the_image() {
        let model = floor_decal();
        let inverse = model.inverse().unwrap();
        // Its centre is the image's middle.
        let centre = box_point(&inverse, Vec3::new(3.0, 0.0, -1.0));
        assert!(inside(centre));
        assert_eq!(projected_uv(centre), [0.5, 0.5]);
        // Looking down -y: the box's +z is world up, and turned a quarter
        // round y its +x is world -z, its +y world -x.
        let right = box_point(&inverse, Vec3::new(3.0, 0.0, -1.9));
        assert!(close(right.x, 0.45) && close(right.y, 0.0));
        let top = box_point(&inverse, Vec3::new(2.2, 0.0, -1.0));
        let uv = projected_uv(top);
        assert!(close(uv[0], 0.5) && close(uv[1], 0.1), "near the image's top: {uv:?}");
        // Through the depth of the box and no further.
        assert!(inside(box_point(&inverse, Vec3::new(3.0, 0.45, -1.0))));
        assert!(!inside(box_point(&inverse, Vec3::new(3.0, 0.55, -1.0))));
        assert!(!inside(box_point(&inverse, Vec3::new(3.0, 0.0, 0.1))));
    }

    #[test]
    fn surfaces_turned_away_fade_out() {
        // Facing it: all of it; at the angle and past: none.
        assert_eq!(angle_fade(1.0, 70.0), 1.0);
        assert_eq!(angle_fade(70f32.to_radians().cos(), 70.0), 0.0);
        assert_eq!(angle_fade(0.0, 70.0), 0.0);
        assert_eq!(angle_fade(-1.0, 70.0), 0.0);
        // Inside 70% of the angle it's whole; it fades between.
        assert_eq!(angle_fade(45f32.to_radians().cos(), 70.0), 1.0);
        let between = angle_fade(60f32.to_radians().cos(), 70.0);
        assert!(between > 0.0 && between < 1.0, "{between}");
        // Fading at 180 reaches surfaces facing away; tiny angles work.
        assert!(angle_fade(-0.5, 180.0) > 0.0);
        assert_eq!(angle_fade(1.0, 0.0), 1.0);
    }

    #[test]
    fn decals_fade_at_the_ends_of_their_box_and_far_away() {
        assert_eq!(edge_fade(0.0), 1.0);
        assert_eq!(edge_fade(0.39), 1.0);
        assert_eq!(edge_fade(-0.5), 0.0);
        assert!(edge_fade(0.45) > 0.0 && edge_fade(0.45) < 1.0);
        assert_eq!(distance_fade(1000.0, 0.0), 1.0);
        assert_eq!(distance_fade(80.0, 100.0), 1.0);
        assert_eq!(distance_fade(100.0, 100.0), 0.0);
        assert!(distance_fade(95.0, 100.0) < 1.0);
    }

    #[test]
    fn decals_out_of_view_or_too_far_are_culled() {
        let camera = crate::Camera3D {
            eye: Vec3::new(0.0, 2.0, 6.0),
            target: Vec3::ZERO,
            ..Default::default()
        };
        let vp = camera.view_projection(crate::VIEW_ASPECT);
        let at = |x: f32, z: f32| Decal {
            model: Mat4::translation(Vec3::new(x, 0.0, z)),
            ..Default::default()
        };
        assert!(in_view(&at(0.0, 0.0), &vp, camera.eye));
        assert!(!in_view(&at(0.0, 20.0), &vp, camera.eye), "behind the camera");
        assert!(!in_view(&at(60.0, 0.0), &vp, camera.eye), "off to the side");
        let far = Decal { draw_distance: 3.0, ..at(0.0, -10.0) };
        assert!(!in_view(&far, &vp, camera.eye), "past its draw distance");
        let near = Decal { draw_distance: 30.0, ..far };
        assert!(in_view(&near, &vp, camera.eye));
        assert!(!in_view(&Decal { opacity: 0.0, ..at(0.0, 0.0) }, &vp, camera.eye));
        let flat = Decal { model: Mat4::scale(Vec3::new(1.0, 1.0, 0.0)), ..Default::default() };
        assert!(!in_view(&flat, &vp, camera.eye), "no depth, nothing to project through");
    }

    #[test]
    fn decals_draw_by_run_then_sort_order_sharing_draws_by_material() {
        let q = |run: u32, sort_order: i32, material: usize| Queued {
            decal: Decal { sort_order, material: MaterialId(material), ..Default::default() },
            camera: 0,
            run,
        };
        let mut decals = vec![q(1, 0, 2), q(0, 5, 1), q(0, 0, 2), q(0, 0, 1), q(0, 0, 2)];
        let batches = order(&mut decals);
        assert_eq!(
            batches,
            vec![
                (0, MaterialId(1), 0..1),
                (0, MaterialId(2), 1..3),
                (0, MaterialId(1), 3..4),
                (1, MaterialId(2), 4..5),
            ]
        );
    }

    #[test]
    fn the_shader_is_valid_and_its_decal_matches() {
        use wgpu::naga;
        for multisampled in [false, true] {
            let source = decal_shader(multisampled);
            let module = naga::front::wgsl::parse_str(&source).expect("the shader parses");
            let mut validator = naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            );
            validator.validate(&module).expect("the shader is valid");
            let (_, ty) = module
                .types
                .iter()
                .find(|(_, t)| t.name.as_deref() == Some("Decal"))
                .expect("a Decal struct");
            let naga::TypeInner::Struct { span, .. } = ty.inner else { panic!("not a struct") };
            assert_eq!(span as usize, std::mem::size_of::<GpuDecal>());
        }
    }
}

#[cfg(all(test, feature = "hooks"))]
mod gpu_tests {
    use crate::*;

    #[derive(Clone, Copy, Debug)]
    enum Mode {
        Plain,
        Antialiased,
        Pixelated,
    }

    const MODES: [Mode; 3] = [Mode::Plain, Mode::Antialiased, Mode::Pixelated];

    fn camera() -> Camera3D {
        Camera3D {
            eye: Vec3::new(0.0, 3.0, 5.0),
            target: Vec3::new(0.0, 0.0, -1.0),
            ..Default::default()
        }
    }

    fn pixel(p: Vec3) -> (u32, u32) {
        let ndc = camera().view_projection(VIEW_ASPECT).transform_point(p);
        let x = ((ndc.x * 0.5 + 0.5) * VIEW_WIDTH as f32) as u32;
        let y = ((0.5 - ndc.y * 0.5) * VIEW_HEIGHT as f32) as u32;
        (x.min(VIEW_WIDTH - 1), y.min(VIEW_HEIGHT - 1))
    }

    fn rgb(f: &[u8], (x, y): (u32, u32)) -> [i32; 3] {
        let i = ((y * VIEW_WIDTH + x) * 4) as usize;
        [i32::from(f[i]), i32::from(f[i + 1]), i32::from(f[i + 2])]
    }

    fn red(f: &[u8], at: (u32, u32)) -> bool {
        let [r, g, b] = rgb(f, at);
        r > g + 40 && r > b + 40
    }

    /// Looking straight down -y, `size` across (x, then world z) and
    /// `depth` deep, centred on `at`.
    fn looking_down(at: Vec3, size: f32, depth: f32) -> Mat4 {
        Mat4::translation(at)
            * Mat4::rotation_x(-std::f32::consts::FRAC_PI_2)
            * Mat4::scale(Vec3::new(size, size, depth))
    }

    /// A grey floor and, behind, a wall facing +z with its face at z = -3;
    /// then `decals` (each made with a red material).
    fn frame(mode: Mode, decals: &[Decal]) -> Option<Vec<u8>> {
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let mut r = match pollster::block_on(Renderer::headless((VIEW_WIDTH, VIEW_HEIGHT), format))
        {
            Ok(r) => r,
            Err(e) => {
                eprintln!("No GPU adapter available ({e}): skipping a decal test");
                return None;
            }
        };
        let scope = r.device().push_error_scope(wgpu::ErrorFilter::Validation);
        r.set_mesh_pixelated(matches!(mode, Mode::Pixelated));
        if !matches!(mode, Mode::Pixelated) {
            r.set_mesh_antialiasing(matches!(mode, Mode::Antialiased));
        }
        let floor = r.load_mesh(&MeshData::plane(20.0, 20.0));
        let cube = r.load_mesh(&MeshData::cube(1.0));
        let paint = r.create_material(&MeshMaterial {
            base_color: Color::rgb8(255, 0, 0),
            ..MeshMaterial::default()
        });
        r.set_camera3d(&camera());
        let grey = Color::rgb8(150, 150, 150);
        r.mesh(floor, &Mat4::IDENTITY, grey);
        let wall =
            Mat4::translation(Vec3::new(0.0, 2.0, -3.5)) * Mat4::scale(Vec3::new(10.0, 4.0, 1.0));
        r.mesh(cube, &wall, grey);
        for d in decals {
            r.decal3d(&Decal { material: paint, ..*d });
        }
        r.present(Color::BLACK);
        assert!(pollster::block_on(scope.pop()).is_none(), "a validation error ({mode:?})");
        r.read_offscreen()
    }

    #[test]
    fn a_decal_colours_the_floor_inside_its_box_only() {
        let decal = Decal { model: looking_down(Vec3::ZERO, 2.0, 1.0), ..Default::default() };
        for mode in MODES {
            let Some(without) = frame(mode, &[]) else { return };
            let Some(with) = frame(mode, &[decal]) else { return };
            assert!(red(&with, pixel(Vec3::ZERO)), "in the middle ({mode:?})");
            assert!(red(&with, pixel(Vec3::new(0.7, 0.0, 0.7))), "near a corner ({mode:?})");
            assert!(!red(&without, pixel(Vec3::ZERO)), "no decal, no red ({mode:?})");
            for outside in
                [Vec3::new(1.4, 0.0, 0.0), Vec3::new(0.0, 0.0, -1.4), Vec3::new(-2.0, 0.0, 1.0)]
            {
                let at = pixel(outside);
                assert_eq!(
                    rgb(&with, at),
                    rgb(&without, at),
                    "untouched at {outside:?} ({mode:?})"
                );
            }
        }
    }

    #[test]
    fn a_decal_fades_on_surfaces_turned_away_from_it() {
        // Down onto the floor where it meets the wall: the box takes in the
        // foot of the wall, which faces across it, not up into it.
        let decal = Decal {
            model: looking_down(Vec3::new(0.0, 0.5, -3.0), 2.0, 2.0),
            ..Default::default()
        };
        for mode in MODES {
            let Some(without) = frame(mode, &[]) else { return };
            let Some(with) = frame(mode, &[decal]) else { return };
            assert!(red(&with, pixel(Vec3::new(0.0, 0.0, -2.5))), "the floor ({mode:?})");
            let wall = pixel(Vec3::new(0.0, 1.0, -2.99));
            assert_eq!(rgb(&with, wall), rgb(&without, wall), "the wall ({mode:?})");
            // Turned less than its fade angle, a wall gets it.
            let steep = Decal { fade_angle: 180.0, ..decal };
            let Some(all) = frame(mode, &[steep]) else { return };
            assert!(red(&all, wall), "a wide fade angle reaches the wall ({mode:?})");
        }
    }

    #[test]
    fn frames_without_decals_in_view_are_byte_identical() {
        // Behind the camera, so culled: the run draws as it did without.
        let behind = Decal {
            model: looking_down(Vec3::new(0.0, 0.0, 20.0), 2.0, 1.0),
            ..Default::default()
        };
        let far = Decal {
            draw_distance: 2.0,
            ..Decal { model: looking_down(Vec3::ZERO, 2.0, 1.0), ..Default::default() }
        };
        for mode in MODES {
            let Some(without) = frame(mode, &[]) else { return };
            let Some(culled) = frame(mode, &[behind, far]) else { return };
            assert!(without == culled, "identical ({mode:?})");
        }
    }

    #[test]
    fn a_camera_inside_a_decals_box_still_sees_it() {
        // A tall box round the camera and the floor below it.
        let decal = Decal {
            model: looking_down(Vec3::new(0.0, 2.0, 1.0), 12.0, 6.0),
            ..Default::default()
        };
        let Some(f) = frame(Mode::Plain, &[decal]) else { return };
        assert!(red(&f, pixel(Vec3::new(0.0, 0.0, 1.0))));
    }
}
