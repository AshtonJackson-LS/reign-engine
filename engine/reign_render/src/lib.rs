//! wgpu renderer for the Reign engine.
//!
//! Positions are in world pixels on a fixed 640x360 view. The game draws into
//! an offscreen target sized to the view times the largest whole-number scale
//! that fits the window (3x on 1080p, 4x on 1440p), then copies it to the
//! window, letterboxing the rest. Because the target already has screen
//! resolution, art can mix pixel densities: 1x tiles show as chunky pixels
//! while a 2x or 3x hero or showpiece prop keeps its finer detail, and the
//! camera can move by less than a world pixel. The target is HDR: lights,
//! bloom, light shafts and grading are applied as it's copied to the window
//! (see the `post` module).
//!
//! Game UI that should fill the whole window (not just the letterboxed
//! view) goes on [`Layer::Screen`], in window pixels.
//!
//! Menus and HUD go on the [`Layer::Overlay`], drawn over the finished
//! frame so lighting, bloom and grading leave them as drawn.
//!
//! 3D meshes ([`Renderer::load_mesh`], [`Renderer::mesh`]) are drawn into the
//! same world, in draw order with the 2D, through a [`Camera3D`]: see the
//! `mesh` module.
//!
//! With the `hooks` feature, a host such as an editor can send the finished
//! frame to a texture of its own instead of the window
//! ([`Renderer::set_offscreen`]) and then draw the window itself
//! ([`Renderer::present_with`]). Without it, [`Renderer::present`] always
//! draws to the window.

pub mod clouds;
mod color;
pub mod decals;
mod dof;
mod fog;
mod gpu_cull;
pub mod math3d;
mod mesh;
mod mips;
mod ocean;
mod post;
mod prefilter;
mod shaders;
mod simplify;
mod ssao;
mod texture_cache;
pub mod timing;
mod volumetric;
mod water;

pub use color::Color;
pub use decals::{Decal, MAX_DECALS};
pub use dof::{DepthOfField, DofMode, DofQuality, FILM_HEIGHT};
pub use fog::{Fog, FogStyle, MAX_STIRS, Stir};
pub use math3d::{Camera3D, Mat4, Projection, Vec3};
pub use mesh::{
    Bender, Celestial, Clouds, DistanceFog, DrawStats, Environment, FogMode, HeightFog,
    LIGHT_SHADOW_MAPS, LIGHT_SHADOW_SIZE, LIGHTS_PER_OBJECT, MAX_BENDERS, MAX_CAMERAS_3D,
    MAX_CASCADES, MAX_JOINT_MATRICES, MAX_LIGHTS_3D, MAX_PROBES, MAX_SWAYS, MAX_WIND_ZONES,
    MSAA_SAMPLES, MaterialId, MeshData, MeshFlags, MeshId, MeshMaterial, MeshShader,
    MetallicChannels, PROBE_SIZE, PointLight3D, ReflectionProbe, SHADOW_MAP_SIZE, Shadows, Spot,
    Sun, Sway, SwayMask, Vertex3D, Wind, WindSource, gust, wind_seconds,
};

pub use ocean::{
    Floater, MAX_FLOATERS, MAX_OCEAN_WAVES, MAX_WAKE_SEGMENTS, Ocean, OceanDetail, OceanWave,
    SNELL_WINDOW_DEGREES, WAKE_SECONDS, WATER_IOR, WakePoint, WakeTrail, crest as ocean_crest,
    displacement as ocean_displacement, height_at as ocean_height_at, snell_window,
    underwater as ocean_underwater, underwater_absorption, underwater_transmittance, wake_segments,
};
pub use post::{
    CameraEffects, FigureGlow, LensDistortion, Light, LightLayers, Lighting, Shafts, Tonemapping,
    WhiteBalance, white_balance_matrix,
};
use post::{HDR_FORMAT, Post};
pub use ssao::AmbientOcclusion;
pub use texture_cache::TextureCache;
pub use volumetric::{
    FogVolume, MAX_FOG_VOLUMES, STIR_RADIUS, STIR_REACH, STIR_UP, VolumetricFog, VolumetricQuality,
    box_interval, height_fog_optical_depth, phase_hg, steady_wind, stir_clearing,
};
pub use water::{MAX_WATER_BODIES, MAX_WATER_COLUMNS, WaterStyle, WaterSurface};
#[cfg(feature = "hooks")]
pub use wgpu;

/// How much of the world is visible, in world pixels. 1x art has one texel
/// per world pixel.
pub const VIEW_WIDTH: u32 = 640;
pub const VIEW_HEIGHT: u32 = 360;
/// The view's width over its height, for 3D projections.
pub const VIEW_ASPECT: f32 = VIEW_WIDTH as f32 / VIEW_HEIGHT as f32;

/// Sprite textures: sRGB art, read back as linear.
const TEXTURE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// Normal maps and light masks are data, not colours: read back as stored.
const MATERIAL_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const INITIAL_RECT_CAPACITY: usize = 1024;
const INITIAL_SPRITE_CAPACITY: usize = 64;
/// A sprite instance's attributes, for the pipelines that draw sprites.
const SPRITE_ATTRS: [wgpu::VertexAttribute; 10] = wgpu::vertex_attr_array![
    0 => Float32x2, 1 => Float32x2, 2 => Float32x2, 3 => Float32x2, 4 => Float32x4, 5 => Float32x2,
    7 => Float32, 8 => Float32x4, 9 => Float32x2, 10 => Float32
];

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct RectInstance {
    pos: [f32; 2],
    /// The edge from `pos` to the next corner along x, and along y. A plain
    /// rectangle is `(w, 0)` and `(0, h)`; a line or a trail segment is a
    /// parallelogram with the same two edges turned.
    edge_x: [f32; 2],
    edge_y: [f32; 2],
    color: [f32; 4],
}

// The rectangle depth pipeline in `dof.rs` assumes this stride.
const _: () = assert!(std::mem::size_of::<RectInstance>() == 40);

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct SpriteInstance {
    pos: [f32; 2],
    size: [f32; 2],
    uv_min: [f32; 2],
    uv_max: [f32; 2],
    color: [f32; 4],
    crimson: [f32; 2],
    /// How far its top edge is pushed sideways, in pixels (swaying in the
    /// wind); its bottom edge stays put.
    sway: f32,
    /// How it's turned and scaled about `pivot`: where the x axis goes
    /// (`turn[0..2]`) and where the y axis goes (`turn[2..4]`), in view
    /// pixels. [`UNTURNED`] leaves it as placed.
    turn: [f32; 4],
    pivot: [f32; 2],
    /// Its [`SpriteLayer`]: 0 scenery, 1 figures.
    layer: f32,
}

/// A sprite drawn as placed, neither turned nor scaled.
const UNTURNED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];

/// A texture loaded with [`Renderer::load_texture`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextureId(usize);

struct Texture {
    size: (u32, u32),
    /// sRGB colour, or data.
    format: wgpu::TextureFormat,
    texture: wgpu::Texture,
    /// The texture with mipmaps, for mesh materials: made the first time a
    /// material uses it.
    mipped: Option<wgpu::TextureView>,
    /// Prefiltered (GGX) levels of it as a panorama, made the first time
    /// an environment uses it.
    prefiltered: Option<wgpu::TextureView>,
    bind_group: wgpu::BindGroup,
    /// The normal map and light mask packed into one image of the same size,
    /// from [`Renderer::set_material`].
    material: Option<wgpu::BindGroup>,
}

/// What a sprite is to the lights: see [`Renderer::set_sprite_layer`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SpriteLayer {
    /// The world the figures stand in.
    #[default]
    Scenery,
    /// Characters, and anything else that lights should be able to treat
    /// apart from what's behind it.
    Figures,
}

/// How a draw combines with what's under it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Blend {
    /// Covers what's under it by its alpha.
    #[default]
    Alpha,
    /// Adds its colour, scaled by its alpha: glows, flares, light.
    Add,
}

/// Which pass a draw lands in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Layer {
    /// The lit HDR world: lights, bloom and grading apply.
    #[default]
    World,
    /// Over the finished frame, exactly as drawn: menus and HUD. Same world
    /// pixel coordinates; fog is not drawn here.
    Overlay,
    /// Over everything, across the whole window (letterbox bars included),
    /// in window pixels from its top-left corner: see
    /// [`Renderer::screen_size`]. The offset and draw scale don't apply;
    /// fog and water are not drawn here. The game's Canvas UI.
    Screen,
}

/// A run of consecutive draws of one kind, kept in submission order so
/// sprites and rectangles layer the way they were queued.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Batch {
    Rects {
        blend: Blend,
        start: u32,
        end: u32,
    },
    Sprites {
        blend: Blend,
        texture: usize,
        start: u32,
        end: u32,
    },
    Fog {
        start: u32,
        end: u32,
    },
    /// Drawn from a copy of the world so far: the world pass stops here.
    Water {
        start: u32,
        end: u32,
    },
    /// Instances of one mesh with one material. Consecutive mesh batches of
    /// one run share a pass with a depth buffer: the world pass stops for
    /// them.
    Meshes(mesh::MeshDraw),
    /// The environment's sky, over everything before it.
    Sky,
}

pub struct Renderer {
    /// The window; `None` for a renderer made with `Renderer::headless`.
    surface: Option<wgpu::Surface<'static>>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    target: Target,
    /// Percent of the window's size the world is drawn at.
    render_scale: u32,
    /// Indexed by [`Blend`].
    rect_pipelines: [wgpu::RenderPipeline; 2],
    rect_buffer: wgpu::Buffer,
    rect_capacity: usize,
    rects: Vec<RectInstance>,
    sprite_pipelines: [wgpu::RenderPipeline; 2],
    /// Draws the sprites again into the material target.
    material_pipeline: wgpu::RenderPipeline,
    /// The material of a sprite with none: it lights the old way.
    default_material: wgpu::BindGroup,
    /// How many textures have a material; the material pass is skipped at 0.
    materials: usize,
    /// The same pipelines for the window's format, for the overlay.
    overlay_rect_pipelines: [wgpu::RenderPipeline; 2],
    overlay_sprite_pipelines: [wgpu::RenderPipeline; 2],
    sprite_buffer: wgpu::Buffer,
    sprite_capacity: usize,
    sprites: Vec<SpriteInstance>,
    /// Each sprite's depth for depth of field, negative for none, and the
    /// depth sprites queued from now on get.
    sprite_depths: Vec<f32>,
    sprite_depth: Option<f32>,
    sprite_layer: SpriteLayer,
    sprite_gain: [f32; 4],
    /// Whether a figure is queued, so the material pass has to run.
    figures: bool,
    /// The depths' instance buffer and its capacity, once depth of field
    /// has needed it.
    sprite_depth_buffer: Option<(wgpu::Buffer, usize)>,
    /// Each rectangle's depth, like `sprite_depths`, and its buffer.
    rect_depths: Vec<f32>,
    rect_depth_buffer: Option<(wgpu::Buffer, usize)>,
    /// Depth of field, made the first frame it's on (or the first frame
    /// volumetric fog needs its depth).
    dof: Option<dof::Dof>,
    /// Volumetric fog's settings, kept between frames, and its pass, made
    /// the first frame it has something to march.
    volumetric_fog: Option<volumetric::VolumetricFog>,
    volumetric: Option<volumetric::Volumetric>,
    /// Volumetric clouds' march, made the first frame they're drawn.
    clouds: Option<clouds::CloudPass>,
    fog: fog::FogPass,
    water: water::WaterPass,
    meshes: mesh::MeshPass,
    mips: mips::MipMaker,
    prefilter: prefilter::Prefilter,
    /// The 3D camera's view-projection and eye, for meshes queued from now
    /// on, and the camera itself: shadows are fitted to the last one set.
    camera3d: (Mat4, Vec3),
    shadow_camera: Camera3D,
    /// Bumped by [`Renderer::new_mesh_run`]: meshes of different runs don't
    /// share depth.
    mesh_run: u32,
    textures: Vec<Texture>,
    batches: Vec<Batch>,
    /// Mesh draw calls and mesh instances in the last frame presented.
    mesh_stats: (usize, usize),
    frame_stats: mesh::DrawStats,
    overlay: Vec<Batch>,
    /// [`Layer::Screen`]'s draws, over the whole window.
    screen: Vec<Batch>,
    layer: Layer,
    offset: [f32; 2],
    draw_scale: f32,
    blend: Blend,
    tex_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    post: Post,
    /// Where [`Renderer::present`] draws instead of the window, if set.
    #[cfg(feature = "hooks")]
    offscreen: Option<Offscreen>,
}

/// A texture the whole frame (world, post and overlay) can be drawn into
/// instead of the window, in the window's format so the same pipelines
/// apply. Made by [`Renderer::create_offscreen`].
#[cfg(feature = "hooks")]
#[derive(Clone, Debug)]
pub struct Offscreen {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    /// The same pixels read as plain (non-sRGB) bytes, for UI libraries such
    /// as egui that expect a texture to hold gamma-encoded values and do
    /// the conversion themselves. Draw into `view`; show `raw_view`.
    pub raw_view: wgpu::TextureView,
    /// Width and height in pixels.
    pub size: (u32, u32),
}

/// Offscreen HDR target at view size times `scale`, and beside it the
/// material target of the same size: what lights read to shade sprites with
/// normal maps (see [`Renderer::set_material`]).
struct Target {
    scale: u32,
    /// The world target itself, copied for water to read.
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    material: wgpu::TextureView,
}

/// The device every headless renderer and test in this process draws on,
/// made the first time it's asked for, or why there isn't one.
///
/// It's shared because making one per renderer can hang. Tests run on
/// threads that come and go, and NVIDIA's Windows Vulkan driver (seen with
/// 621.47) deadlocks when one thread makes a device while another that used
/// the GPU exits: the first holds a driver lock and waits to load a DLL, the
/// second holds Windows' DLL lock and waits for the driver's.
#[cfg(any(test, feature = "hooks"))]
pub(crate) fn shared_device() -> Result<(wgpu::Device, wgpu::Queue), String> {
    static SHARED: std::sync::OnceLock<Result<(wgpu::Device, wgpu::Queue), String>> =
        std::sync::OnceLock::new();
    let make = async {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions::default())
            .await
            .map_err(|e| e.to_string())?;
        adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("reign headless device"),
                // Lets culling on the GPU start indirect draws anywhere in
                // its buffer of instances; without it the CPU culls.
                // BC textures, where the GPU reads them, for compressed
                // model textures. Timestamps, to time passes when asked.
                required_features: adapter.features()
                    & (wgpu::Features::INDIRECT_FIRST_INSTANCE
                        | wgpu::Features::TEXTURE_COMPRESSION_BC
                        | wgpu::Features::TIMESTAMP_QUERY),
                ..Default::default()
            })
            .await
            .map_err(|e| e.to_string())
    };
    SHARED.get_or_init(|| pollster::block_on(make)).clone()
}

impl Renderer {
    /// `target` is the window; `size` its current size in physical pixels.
    pub async fn new(
        target: impl Into<wgpu::SurfaceTarget<'static>>,
        size: (u32, u32),
    ) -> Result<Self, String> {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let surface = instance.create_surface(target).map_err(|e| e.to_string())?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            })
            .await
            .map_err(|e| e.to_string())?;
        log::info!("GPU: {:?}", adapter.get_info());
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("reign device"),
                // Lets culling on the GPU start indirect draws anywhere in
                // its buffer of instances; without it the CPU culls.
                // BC textures, where the GPU reads them, for compressed
                // model textures. Timestamps, to time passes when asked.
                required_features: adapter.features()
                    & (wgpu::Features::INDIRECT_FIRST_INSTANCE
                        | wgpu::Features::TEXTURE_COMPRESSION_BC
                        | wgpu::Features::TIMESTAMP_QUERY),
                ..Default::default()
            })
            .await
            .map_err(|e| e.to_string())?;

        let caps = surface.get_capabilities(&adapter);
        let format = caps.formats.iter().copied().find(|f| f.is_srgb()).unwrap_or(caps.formats[0]);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.0.max(1),
            height: size.1.max(1),
            // Vsync without the input lag of a deep queue.
            present_mode: wgpu::PresentMode::AutoVsync,
            desired_maximum_frame_latency: 1,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&device, &config);
        Ok(Self::with_device(device, queue, Some(surface), config))
    }

    /// A renderer with no window, on the default adapter: it only draws into
    /// an offscreen frame ([`Renderer::set_offscreen`]), which starts out
    /// `size` pixels in `format`. For tests and tools that need to see a
    /// frame; [`Renderer::present`] does nothing until an offscreen is set.
    /// Every headless renderer in a process draws on one shared device.
    #[cfg(feature = "hooks")]
    pub async fn headless(size: (u32, u32), format: wgpu::TextureFormat) -> Result<Self, String> {
        let (device, queue) = shared_device()?;
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.0.max(1),
            height: size.1.max(1),
            present_mode: wgpu::PresentMode::AutoVsync,
            desired_maximum_frame_latency: 1,
            alpha_mode: wgpu::CompositeAlphaMode::Auto,
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        let mut renderer = Self::with_device(device, queue, None, config);
        let offscreen = renderer.create_offscreen(size.0, size.1);
        renderer.set_offscreen(Some(offscreen));
        Ok(renderer)
    }

    /// A second renderer on this one's GPU, with no window: it draws into
    /// its own offscreen frame, `size` pixels in this one's format. For
    /// previews beside the main view (the Material tab), whose frames can
    /// be shown wherever this renderer's textures can.
    #[cfg(feature = "hooks")]
    pub fn sibling(&self, size: (u32, u32)) -> Renderer {
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            width: size.0.max(1),
            height: size.1.max(1),
            ..self.config.clone()
        };
        let mut renderer = Self::with_device(self.device.clone(), self.queue.clone(), None, config);
        let offscreen = renderer.create_offscreen(size.0, size.1);
        renderer.set_offscreen(Some(offscreen));
        renderer
    }

    /// Everything but the window: pipelines, targets and post, for frames
    /// in `config.format`.
    fn with_device(
        device: wgpu::Device,
        queue: wgpu::Queue,
        surface: Option<wgpu::Surface<'static>>,
        config: wgpu::SurfaceConfiguration,
    ) -> Self {
        let format = config.format;
        let rect_pipelines =
            [Blend::Alpha, Blend::Add].map(|b| create_rect_pipeline(&device, HDR_FORMAT, b));
        let overlay_rect_pipelines =
            [Blend::Alpha, Blend::Add].map(|b| create_rect_pipeline(&device, format, b));
        let rect_buffer = create_instance_buffer::<RectInstance>(&device, INITIAL_RECT_CAPACITY);
        let (tex_layout, sampler) = create_texture_binding(&device);
        let sprite_pipelines = [Blend::Alpha, Blend::Add]
            .map(|b| create_sprite_pipeline(&device, &tex_layout, HDR_FORMAT, b));
        let material_pipeline = create_material_pipeline(&device, &tex_layout);
        let default_material = texture_bind(
            &device,
            &queue,
            &tex_layout,
            &sampler,
            &[0, 0, 0, 0],
            (1, 1),
            MATERIAL_FORMAT,
        );
        let overlay_sprite_pipelines = [Blend::Alpha, Blend::Add]
            .map(|b| create_sprite_pipeline(&device, &tex_layout, format, b));
        let sprite_buffer =
            create_instance_buffer::<SpriteInstance>(&device, INITIAL_SPRITE_CAPACITY);
        let fog = fog::FogPass::new(&device, HDR_FORMAT);
        let water = water::WaterPass::new(&device, HDR_FORMAT);
        let target = create_target(&device, view_scale(config.width, config.height));
        let meshes = mesh::MeshPass::new(&device, &queue, HDR_FORMAT, target.size());
        let mips = mips::MipMaker::new(&device);
        let prefilter = prefilter::Prefilter::new(&device);
        let post = Post::new(
            &device,
            &tex_layout,
            &sampler,
            format,
            &target.view,
            &target.material,
            target.size(),
        );

        Renderer {
            surface,
            device,
            queue,
            config,
            target,
            rect_pipelines,
            rect_buffer,
            rect_capacity: INITIAL_RECT_CAPACITY,
            rects: Vec::with_capacity(INITIAL_RECT_CAPACITY),
            sprite_pipelines,
            material_pipeline,
            default_material,
            materials: 0,
            overlay_rect_pipelines,
            overlay_sprite_pipelines,
            sprite_buffer,
            sprite_capacity: INITIAL_SPRITE_CAPACITY,
            sprites: Vec::with_capacity(INITIAL_SPRITE_CAPACITY),
            sprite_depths: Vec::new(),
            sprite_depth: None,
            sprite_layer: SpriteLayer::default(),
            sprite_gain: [1.0; 4],
            figures: false,
            sprite_depth_buffer: None,
            rect_depths: Vec::new(),
            rect_depth_buffer: None,
            dof: None,
            volumetric_fog: None,
            volumetric: None,
            clouds: None,
            fog,
            water,
            meshes,
            mips,
            prefilter,
            camera3d: {
                let camera = Camera3D::default();
                (camera.view_projection(VIEW_ASPECT), camera.eye)
            },
            shadow_camera: Camera3D::default(),
            mesh_run: 0,
            textures: Vec::new(),
            batches: Vec::new(),
            mesh_stats: (0, 0),
            frame_stats: Default::default(),
            overlay: Vec::new(),
            screen: Vec::new(),
            layer: Layer::World,
            offset: [0.0, 0.0],
            draw_scale: 1.0,
            render_scale: 100,
            blend: Blend::Alpha,
            tex_layout,
            sampler,
            post,
            #[cfg(feature = "hooks")]
            offscreen: None,
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        if let Some(surface) = &self.surface {
            surface.configure(&self.device, &self.config);
        }
        self.fit_target();
    }

    /// The size of what [`Renderer::present`] draws into: the window, or the
    /// offscreen texture when one is set.
    fn output_size(&self) -> (u32, u32) {
        #[cfg(feature = "hooks")]
        if let Some(offscreen) = &self.offscreen {
            return offscreen.size;
        }
        (self.config.width, self.config.height)
    }

    /// The size of what [`Renderer::present`] draws into, in pixels: the
    /// window, or the offscreen texture when one is set. [`Layer::Screen`]
    /// draws in these pixels.
    pub fn screen_size(&self) -> (u32, u32) {
        self.output_size()
    }

    /// Where a point queued now lands in view pixels, and how much each axis
    /// stretches: the offset and draw scale, or on [`Layer::Screen`] window
    /// pixels mapped onto the view.
    fn place(&self, (x, y): (f32, f32)) -> ([f32; 2], [f32; 2]) {
        if self.layer == Layer::Screen {
            let (w, h) = self.output_size();
            let k = [VIEW_WIDTH as f32 / w.max(1) as f32, VIEW_HEIGHT as f32 / h.max(1) as f32];
            return ([x * k[0], y * k[1]], k);
        }
        let s = self.draw_scale;
        ([(x + self.offset[0]) * s, (y + self.offset[1]) * s], [s, s])
    }

    /// Resizes the HDR target to the output's whole-number view scale.
    fn fit_target(&mut self) {
        let (width, height) = self.output_size();
        // Part of the window's size, rounded up to a whole-number scale.
        let scale = (view_scale(width, height) * self.render_scale).div_ceil(100).max(1);
        if scale != self.target.scale {
            self.target = create_target(&self.device, scale);
            self.meshes.resize(&self.device, self.target.size());
            if let Some(dof) = &mut self.dof {
                dof.forget_targets();
            }
            self.post.resize(
                &self.device,
                &self.sampler,
                &self.target.view,
                &self.target.material,
                self.target.size(),
            );
        }
    }

    /// Draws the world at this percent of the window's size (25 to 100) and
    /// enlarges it to fit; overlays and the UI stay sharp. Pixels are most of
    /// a 3D frame's cost on the GPU, and 75 needs about half as many. The
    /// target stays a whole multiple of the view, so it's rounded up: at 2560
    /// by 1440, 75 is 1920 by 1080 and 50 is 1280 by 720.
    pub fn set_render_scale(&mut self, percent: u32) {
        let percent = percent.clamp(25, 100);
        if self.render_scale != percent {
            self.render_scale = percent;
            self.fit_target();
        }
    }

    /// World pixels to screen pixels for the current window. Art at density
    /// `d` lands on whole screen pixels when this is a multiple of `d`.
    pub fn scale(&self) -> u32 {
        self.target.scale
    }

    /// Queues a solid rectangle in world pixels, origin top-left. Fractional
    /// positions are honoured down to one screen pixel.
    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: Color) {
        self.parallelogram((x, y), (w, 0.0), (0.0, h), color);
    }

    /// Queues a solid line from `a` to `b` in world pixels, `width` thick
    /// (centred on the line), with flat ends. Like everything else it is
    /// shifted by the offset and scaled by the draw scale, so the width
    /// scales too: divide it by the zoom for a constant on-screen width.
    pub fn line(&mut self, a: (f32, f32), b: (f32, f32), width: f32, color: Color) {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len = dx.hypot(dy);
        if len <= f32::EPSILON || width <= 0.0 {
            return;
        }
        // The line's unit normal, scaled to half the width.
        let (nx, ny) = (-dy / len * width * 0.5, dx / len * width * 0.5);
        self.parallelogram((a.0 + nx, a.1 + ny), (dx, dy), (-2.0 * nx, -2.0 * ny), color);
    }

    /// Queues a solid parallelogram: `origin`, then the two edges leaving it.
    /// This is what [`Renderer::rect`] and [`Renderer::line`] draw, and what
    /// a trail's segments are made of.
    pub fn parallelogram(
        &mut self,
        origin: (f32, f32),
        edge_x: (f32, f32),
        edge_y: (f32, f32),
        color: Color,
    ) {
        let (pos, k) = self.place(origin);
        self.rects.push(RectInstance {
            pos,
            edge_x: [edge_x.0 * k[0], edge_x.1 * k[1]],
            edge_y: [edge_y.0 * k[0], edge_y.1 * k[1]],
            color: color.to_linear(),
        });
        self.rect_depths.push(self.sprite_depth.unwrap_or(-1.0));
        let end = self.rects.len() as u32;
        let blend = self.blend;
        let batches = self.layer_batches();
        match batches.last_mut() {
            Some(Batch::Rects { blend: b, end: last, .. }) if *b == blend => *last = end,
            _ => batches.push(Batch::Rects { blend, start: end - 1, end }),
        }
    }

    /// Uploads an sRGB RGBA8 image for [`Renderer::sprite`] or a mesh
    /// material's base map. Sprites sample it nearest-texel.
    pub fn load_texture(&mut self, rgba: &[u8], width: u32, height: u32) -> TextureId {
        let texture = self.upload(rgba, width, height, TEXTURE_FORMAT);
        self.textures.push(texture);
        TextureId(self.textures.len() - 1)
    }

    /// Uploads an RGBA8 image that holds data rather than colour, read back
    /// exactly as stored: a mesh material's normal map.
    pub fn load_data_texture(&mut self, rgba: &[u8], width: u32, height: u32) -> TextureId {
        let texture = self.upload(rgba, width, height, MATERIAL_FORMAT);
        self.textures.push(texture);
        TextureId(self.textures.len() - 1)
    }

    /// Replaces a loaded texture's pixels (and size) in place, so every draw
    /// using `id` shows the new image: for hot reloading art.
    pub fn replace_texture(&mut self, id: TextureId, rgba: &[u8], width: u32, height: u32) {
        let format = self.textures.get(id.0).map_or(TEXTURE_FORMAT, |t| t.format);
        let texture = self.upload(rgba, width, height, format);
        if let Some(slot) = self.textures.get_mut(id.0) {
            // A material belongs to the old pixels: it stays only if the new
            // image is the same size, so its normals still line up.
            let had = slot.material.is_some();
            let material = slot.material.take().filter(|_| slot.size == texture.size);
            if had && material.is_none() {
                self.materials -= 1;
            }
            *slot = Texture { material, ..texture };
        }
        // The panorama and mesh materials hold the old pixels' view: make
        // them again.
        if self.meshes.panorama() == Some(id) {
            self.meshes.panorama_replaced();
        }
        for material in self.meshes.materials_using(id) {
            if let Some(m) = self.meshes.material(material).copied() {
                self.update_material(material, &m);
            }
        }
    }

    /// Gives a texture a material: its normal map and light mask packed into
    /// one `width` x `height` image, as `reign_assets::lighting::compose_material`
    /// makes it (red and green are the normal's x and y, blue the mask, alpha
    /// 255 where the texture has maps). It must be the same size as the
    /// texture, so each texel lines up with its own. Lights shade the
    /// texture's sprites by it. Read as data, not as colour.
    pub fn set_material(&mut self, id: TextureId, rgba: &[u8], width: u32, height: u32) {
        assert_eq!(rgba.len(), (width * height * 4) as usize, "RGBA8 data size");
        let Some(size) = self.textures.get(id.0).map(|t| t.size) else { return };
        if size != (width, height) {
            log::warn!("material is {width}x{height}, its texture {}x{}: ignored", size.0, size.1);
            self.clear_material(id);
            return;
        }
        let bind = texture_bind(
            &self.device,
            &self.queue,
            &self.tex_layout,
            &self.sampler,
            rgba,
            (width, height),
            MATERIAL_FORMAT,
        );
        if let Some(slot) = self.textures.get_mut(id.0) {
            if slot.material.is_none() {
                self.materials += 1;
            }
            slot.material = Some(bind);
        }
    }

    /// Takes a texture's material away: its sprites light the plain way again.
    pub fn clear_material(&mut self, id: TextureId) {
        if let Some(slot) = self.textures.get_mut(id.0)
            && slot.material.take().is_some()
        {
            self.materials -= 1;
        }
    }

    /// Whether the GPU reads BC7 textures ([`Renderer::load_bc7_texture`]).
    /// Times every pass on the GPU from now on, if it can (see
    /// [`timing`]); [`Renderer::gpu_timings`] reads the last frame's.
    pub fn enable_gpu_timing(&self) -> bool {
        timing::enable(&self.device, &self.queue)
    }

    /// The last frame's passes and when each ran on the GPU, in order,
    /// once [`Renderer::enable_gpu_timing`] is on.
    pub fn gpu_timings(&self) -> Vec<timing::PassTime> {
        timing::read(&self.device)
    }

    pub fn supports_bc7(&self) -> bool {
        self.device.features().contains(wgpu::Features::TEXTURE_COMPRESSION_BC)
    }

    /// Uploads a BC7 texture with its whole mip chain (`levels[0]` is
    /// `width` x `height`, each next level half that, as 16-byte blocks row
    /// by row), for mesh materials: a quarter of an RGBA8 texture's memory,
    /// with no mipmapped copy beside it. `srgb` for colour, else data.
    /// `None` if the GPU can't read BC7 or the levels don't fit the size.
    pub fn load_bc7_texture(
        &mut self,
        width: u32,
        height: u32,
        srgb: bool,
        levels: &[Vec<u8>],
    ) -> Option<TextureId> {
        let texture = self.upload_bc7(width, height, srgb, levels)?;
        self.textures.push(texture);
        Some(TextureId(self.textures.len() - 1))
    }

    /// [`Renderer::replace_texture`] for a BC7 texture: materials using
    /// `id` show the new one. False (and `id` unchanged) if it can't load.
    pub fn replace_bc7_texture(
        &mut self,
        id: TextureId,
        width: u32,
        height: u32,
        srgb: bool,
        levels: &[Vec<u8>],
    ) -> bool {
        let Some(texture) = self.upload_bc7(width, height, srgb, levels) else { return false };
        let Some(slot) = self.textures.get_mut(id.0) else { return false };
        if slot.material.take().is_some() {
            self.materials -= 1;
        }
        *slot = texture;
        for material in self.meshes.materials_using(id) {
            if let Some(m) = self.meshes.material(material).copied() {
                self.update_material(material, &m);
            }
        }
        true
    }

    fn upload_bc7(
        &mut self,
        width: u32,
        height: u32,
        srgb: bool,
        levels: &[Vec<u8>],
    ) -> Option<Texture> {
        let format = if srgb {
            wgpu::TextureFormat::Bc7RgbaUnormSrgb
        } else {
            wgpu::TextureFormat::Bc7RgbaUnorm
        };
        let fits = !levels.is_empty()
            && levels.len() <= mips::level_count((width, height)) as usize
            && width.is_multiple_of(4)
            && height.is_multiple_of(4)
            && levels.iter().enumerate().all(|(i, l)| {
                let (w, h) = ((width >> i).max(1), (height >> i).max(1));
                l.len() == (w.div_ceil(4) * h.div_ceil(4) * 16) as usize
            });
        if !self.supports_bc7() || !fits {
            return None;
        }
        let size = wgpu::Extent3d { width, height, depth_or_array_layers: 1 };
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("BC7 texture"),
            size,
            mip_level_count: levels.len() as u32,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        for (i, level) in levels.iter().enumerate() {
            let extent =
                size.mip_level_size(i as u32, wgpu::TextureDimension::D2).physical_size(format);
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: i as u32,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                level,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(extent.width / 4 * 16),
                    rows_per_image: Some(extent.height / 4),
                },
                extent,
            );
        }
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = bind_texture(&self.device, &self.tex_layout, &view, &self.sampler);
        Some(Texture {
            size: (width, height),
            format,
            texture,
            mipped: Some(view),
            prefiltered: None,
            bind_group,
            material: None,
        })
    }

    /// A loaded texture's size in texels.
    pub fn texture_size(&self, id: TextureId) -> Option<(u32, u32)> {
        self.textures.get(id.0).map(|t| t.size)
    }

    fn upload(
        &mut self,
        rgba: &[u8],
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
    ) -> Texture {
        let texture = upload(&self.device, &self.queue, rgba, (width, height), format);
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = bind_texture(&self.device, &self.tex_layout, &view, &self.sampler);
        Texture {
            size: (width, height),
            format,
            texture,
            mipped: None,
            prefiltered: None,
            bind_group,
            material: None,
        }
    }

    /// Queues the texel rectangle `src` (x, y, w, h) of `texture`, drawn at
    /// world rectangle (x, y, w, h). A texel can cover less than a world
    /// pixel, so sprites can carry finer detail than the room. `flip`
    /// mirrors it horizontally; `tint` multiplies its colours.
    #[allow(clippy::too_many_arguments)]
    pub fn sprite(
        &mut self,
        texture: TextureId,
        src: [f32; 4],
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        flip: bool,
        tint: Color,
    ) {
        let (tw, th) = self.textures[texture.0].size;
        let (u0, u1) = (src[0] / tw as f32, (src[0] + src[2]) / tw as f32);
        let (v0, v1) = (src[1] / th as f32, (src[1] + src[3]) / th as f32);
        let (u0, u1) = if flip { (u1, u0) } else { (u0, u1) };
        let (pos, k) = self.place((x, y));
        let color = tint.to_linear();
        let figure = self.sprite_layer == SpriteLayer::Figures;
        self.sprites.push(SpriteInstance {
            pos,
            size: [w * k[0], h * k[1]],
            uv_min: [u0, v0],
            uv_max: [u1, v1],
            color: std::array::from_fn(|i| color[i] * self.sprite_gain[i]),
            crimson: [0.0; 2],
            sway: 0.0,
            turn: UNTURNED,
            pivot: [0.0; 2],
            layer: if figure { 1.0 } else { 0.0 },
        });
        self.figures |= figure;
        self.sprite_depths.push(self.sprite_depth.unwrap_or(-1.0));
        let end = self.sprites.len() as u32;
        let blend = self.blend;
        let batches = self.layer_batches();
        match batches.last_mut() {
            Some(Batch::Sprites { blend: b, texture: t, end: last, .. })
                if *t == texture.0 && *b == blend =>
            {
                *last = end
            }
            _ => batches.push(Batch::Sprites { blend, texture: texture.0, start: end - 1, end }),
        }
    }

    /// Draws a sprite with animated crimson energy clipped to its silhouette.
    /// Strength fades the effect without replacing the underlying art.
    #[allow(clippy::too_many_arguments)]
    pub fn sprite_crimson(
        &mut self,
        texture: TextureId,
        src: [f32; 4],
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        tint: Color,
        time: f32,
        strength: f32,
    ) {
        self.sprite(texture, src, x, y, w, h, false, tint);
        self.sprites.last_mut().unwrap().crimson = [time, strength.clamp(0.0, 1.0)];
    }

    /// Bends the sprite queued last: its top edge moves `top` world pixels
    /// along x while its bottom edge stays, as grass and plants lean in
    /// the wind. Nothing queued, nothing happens.
    pub fn sway_sprite(&mut self, top: f32) {
        let scale = self.draw_scale;
        if let Some(s) = self.sprites.last_mut() {
            s.sway = top * scale;
        }
    }

    /// Turns the sprite queued last `degrees` clockwise on screen (y grows
    /// downwards) about the world point `pivot`, and scales it by `scale`
    /// about the same point. Its normals turn with it in the lighting pass.
    /// No turn and a scale of one leave it exactly as queued. Nothing queued,
    /// nothing happens.
    pub fn turn_sprite(&mut self, degrees: f32, scale: (f32, f32), pivot: (f32, f32)) {
        if degrees == 0.0 && scale == (1.0, 1.0) {
            return;
        }
        let (pivot, k) = self.place(pivot);
        let Some(s) = self.sprites.last_mut() else {
            return;
        };
        let (sin, cos) = degrees.to_radians().sin_cos();
        // In world pixels: scale, then turn. Then into view pixels, whose
        // axes may be stretched differently (k): K * R * S * K^-1.
        let (a, b) = (cos * scale.0, sin * scale.0);
        let (c, d) = (-sin * scale.1, cos * scale.1);
        s.turn = [a, b * k[1] / k[0], c * k[0] / k[1], d];
        s.pivot = pivot;
    }

    /// Queues a fog volume, shifted by the current offset. It layers with
    /// everything else in the order queued. World layer only.
    pub fn fog(&mut self, fog: Fog) {
        if self.layer != Layer::World {
            return;
        }
        let s = self.draw_scale;
        let fog = Fog {
            x: fog.x * s,
            y: fog.y * s,
            w: fog.w * s,
            h: fog.h * s,
            scale: fog.scale * s,
            drift: (fog.drift.0 * s, fog.drift.1 * s),
            pattern: (fog.pattern.0 * s, fog.pattern.1 * s),
            ..fog
        };
        let end = self.fog.push(fog, self.offset.map(|v| v * s));
        match self.batches.last_mut() {
            Some(Batch::Fog { end: last, .. }) => *last = end,
            _ => self.batches.push(Batch::Fog { start: end - 1, end }),
        }
    }

    /// Disturbs this frame's fog around a point, shifted by the current
    /// offset. Up to [`MAX_STIRS`] a frame; the rest are dropped.
    pub fn stir(&mut self, stir: Stir) {
        let s = self.draw_scale;
        let stir = Stir {
            x: stir.x * s,
            y: stir.y * s,
            radius: stir.radius * s,
            push: (stir.push.0 * s, stir.push.1 * s),
            swirl: stir.swirl * s,
            ..stir
        };
        self.fog.stir(stir, self.offset.map(|v| v * s));
    }

    /// Queues a body of water, shifted by the current offset. It reflects
    /// and refracts everything queued before it and is covered by
    /// everything queued after. World layer only; up to
    /// [`MAX_WATER_BODIES`] a frame.
    pub fn water(&mut self, water: &WaterSurface) {
        if self.layer != Layer::World {
            return;
        }
        let Some(end) = self.water.push(water, self.offset, self.draw_scale) else { return };
        match self.batches.last_mut() {
            Some(Batch::Water { end: last, .. }) => *last = end,
            _ => self.batches.push(Batch::Water { start: end - 1, end }),
        }
    }

    /// Uploads a mesh to draw with [`Renderer::draw_mesh`].
    pub fn load_mesh(&mut self, data: &MeshData) -> MeshId {
        self.meshes.load(&self.device, &self.queue, data)
    }

    /// Marks `lod` as a simpler level of detail of `full`: shadows already
    /// drawn with one stay good for the other (an object switching levels
    /// as the camera moves doesn't redraw the shadow maps).
    pub fn set_lod_of(&mut self, lod: MeshId, full: MeshId) {
        self.meshes.set_lod_of(lod, full);
    }

    /// Swaps a loaded mesh's triangles, keeping its id.
    pub fn replace_mesh(&mut self, id: MeshId, data: &MeshData) {
        self.meshes.replace(&self.device, &self.queue, id, data);
    }

    /// Makes a material to draw meshes with.
    pub fn create_material(&mut self, material: &MeshMaterial) -> MaterialId {
        self.mipmap(material);
        let views = mesh::MaterialViews {
            base: mipped(&self.textures, material.base_map),
            normal: mipped(&self.textures, material.normal_map),
            metallic: mipped(&self.textures, material.metallic_map),
            occlusion: mipped(&self.textures, material.occlusion_map),
            emission: mipped(&self.textures, material.emission_map),
        };
        self.meshes.create_material(&self.device, material, views)
    }

    /// Makes the mipmapped copies of a material's textures it doesn't have.
    fn mipmap(&mut self, material: &MeshMaterial) {
        let maps = [
            material.base_map,
            material.normal_map,
            material.metallic_map,
            material.occlusion_map,
            material.emission_map,
        ];
        for id in maps.into_iter().flatten() {
            if let Some(t) = self.textures.get(id.0)
                && t.mipped.is_none()
            {
                let view = self.mips.make(&self.device, &self.queue, &t.texture);
                self.textures[id.0].mipped = Some(view);
            }
        }
    }

    /// Changes a material: every mesh drawn with it from now on looks new.
    pub fn update_material(&mut self, id: MaterialId, material: &MeshMaterial) {
        self.mipmap(material);
        let views = mesh::MaterialViews {
            base: mipped(&self.textures, material.base_map),
            normal: mipped(&self.textures, material.normal_map),
            metallic: mipped(&self.textures, material.metallic_map),
            occlusion: mipped(&self.textures, material.occlusion_map),
            emission: mipped(&self.textures, material.emission_map),
        };
        self.meshes.update_material(&self.device, id, material, views);
    }

    /// What a material was made from.
    pub fn material(&self, id: MaterialId) -> Option<&MeshMaterial> {
        self.meshes.material(id)
    }

    /// The material [`Renderer::mesh`] draws with: Lit, white, a little
    /// shiny.
    pub fn default_material(&self) -> MaterialId {
        MaterialId(0)
    }

    /// Where meshes queued from now on are seen from. Kept between frames.
    pub fn set_camera3d(&mut self, camera: &Camera3D) {
        self.camera3d = (camera.view_projection(VIEW_ASPECT), camera.eye);
        self.shadow_camera = *camera;
    }

    /// The light that shades every mesh this frame. Kept between frames.
    pub fn set_sun(&mut self, sun: Sun) {
        self.meshes.set_sun(sun);
    }

    /// The wind foliage sways in (draws with [`MeshFlags::wind`]) and what
    /// it parts round (draws with [`MeshFlags::bends`]), in the meshes'
    /// pass and their shadows. Kept between frames.
    pub fn set_wind(&mut self, wind: Wind) {
        self.meshes.set_wind(wind);
    }

    /// Volumetric fog: boxes of fog and the environment's height fog near
    /// the camera, lit through the sun's shadows, over the finished world
    /// before depth of field and bloom. Kept between frames; `None` (or
    /// nothing to march) costs nothing.
    pub fn set_volumetric_fog(&mut self, fog: Option<VolumetricFog>) {
        self.volumetric_fog = fog;
    }

    /// The environment that lights meshes and that [`Renderer::sky`] draws,
    /// or `None` for the [`Sun`]'s flat ambient and no sky. Kept between
    /// frames.
    pub fn set_environment(&mut self, environment: Option<Environment>) {
        let panorama = environment.and_then(|e| e.panorama);
        if let Some(id) = panorama
            && self.textures.get(id.0).is_some_and(|t| t.prefiltered.is_none())
        {
            self.prefilter_panorama(id);
        }
        let view = panorama
            .and_then(|id| self.textures.get(id.0))
            .and_then(|t| t.prefiltered.as_ref().map(|v| (v, mips::level_count(t.size))));
        self.meshes.set_environment(&self.device, &self.queue, environment, view);
    }

    /// Makes a panorama's prefiltered levels: box mipmaps of it, then each
    /// level what a surface of that roughness reflects, in linear HDR.
    fn prefilter_panorama(&mut self, id: TextureId) {
        if self.textures[id.0].mipped.is_none() {
            let view = self.mips.make(&self.device, &self.queue, &self.textures[id.0].texture);
            self.textures[id.0].mipped = Some(view);
        }
        let t = &self.textures[id.0];
        let levels = mips::level_count(t.size);
        let target = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("panorama, prefiltered"),
            size: wgpu::Extent3d { width: t.size.0, height: t.size.1, depth_or_array_layers: 1 },
            mip_level_count: levels,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: HDR_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("prefilter") });
        let source = prefilter::Source::Panorama(t.mipped.as_ref().expect("made above"));
        self.prefilter.run(&self.device, &mut encoder, source, t.size, levels, &target, 0..1);
        self.queue.submit([encoder.finish()]);
        self.textures[id.0].prefiltered =
            Some(target.create_view(&wgpu::TextureViewDescriptor::default()));
    }

    /// Queues the environment's sky, seen through the current [`Camera3D`],
    /// over the whole view: queue it first to have it behind everything.
    /// Does nothing without an environment. Always in the world layer.
    pub fn sky(&mut self) {
        if self.meshes.sky(&self.camera3d.0, self.camera3d.1) {
            self.batches.push(Batch::Sky);
        }
    }

    /// Puts a reflection probe in `slot` (0 to [`MAX_PROBES`] - 1), or takes
    /// it away with `None`. Kept between frames; captured on the next frame
    /// it's new or changed, or every frame if it's realtime.
    pub fn set_reflection_probe(&mut self, slot: usize, probe: Option<ReflectionProbe>) {
        self.meshes.set_probe(slot, probe);
    }

    /// Captures every reflection probe again on the next frame: after the
    /// scene round them changes.
    pub fn refresh_reflection_probes(&mut self) {
        self.meshes.refresh_probes();
    }

    /// Queues a 3D light for this frame's meshes. Past [`MAX_LIGHTS_3D`] a
    /// frame, more are dropped.
    pub fn light3d(&mut self, light: &PointLight3D) {
        self.meshes.light(light);
    }

    /// Queues a decal (see [`Decal`]) in the current run of meshes, seen
    /// through the current [`Camera3D`]: projected onto the run's opaque
    /// meshes after they're drawn. Dropped if it's out of view or past its
    /// draw distance, and past [`MAX_DECALS`] a frame.
    pub fn decal3d(&mut self, decal: &Decal) {
        let camera = self.meshes.camera(&self.camera3d.0, self.camera3d.1);
        self.meshes.decal(camera, self.mesh_run, decal);
    }

    /// [`Renderer::draw_mesh`] with the default material.
    pub fn mesh(&mut self, mesh: MeshId, model: &Mat4, tint: Color) {
        self.draw_mesh(mesh, MaterialId(0), model, tint);
    }

    /// Queues `mesh` placed by `model` (object to 3D world space) with
    /// `material`, its colour multiplied by `tint`, seen through the current
    /// [`Camera3D`]. Always lands in the world, whatever the layer; the 2D
    /// offset and draw scale don't apply.
    pub fn draw_mesh(&mut self, mesh: MeshId, material: MaterialId, model: &Mat4, tint: Color) {
        self.draw_mesh_with(mesh, material, model, tint, MeshFlags::default());
    }

    /// [`Renderer::draw_mesh`], choosing whether it casts and receives
    /// shadows. Draws every submesh with `material`.
    pub fn draw_mesh_with(
        &mut self,
        mesh: MeshId,
        material: MaterialId,
        model: &Mat4,
        tint: Color,
        flags: MeshFlags,
    ) {
        for submesh in 0..self.meshes.submesh_count(mesh) {
            self.draw_submesh(mesh, submesh, material, model, tint, flags);
        }
    }

    /// How many submeshes a loaded mesh has (one per range in
    /// [`MeshData::submeshes`], or one for the whole mesh).
    /// A mesh's bounding sphere: its centre and radius in its own space.
    pub fn mesh_bounds(&self, mesh: MeshId) -> Option<(Vec3, f32)> {
        self.meshes.bounds(mesh)
    }

    /// Whether anything in this sphere may show this frame other than by its
    /// shadow: it's in the current 3D camera's view, or a reflection probe
    /// is being captured. For leaving out whole groups of copies.
    pub fn may_see(&self, centre: Vec3, radius: f32) -> bool {
        mesh::sphere_in_view(&self.camera3d.0, centre, radius) || self.meshes.will_capture()
    }

    pub fn submesh_count(&self, mesh: MeshId) -> usize {
        self.meshes.submesh_count(mesh)
    }

    /// Queues one submesh of `mesh` with its own material: a model with
    /// several materials is drawn a submesh at a time.
    pub fn draw_submesh(
        &mut self,
        mesh: MeshId,
        submesh: usize,
        material: MaterialId,
        model: &Mat4,
        tint: Color,
        flags: MeshFlags,
    ) {
        self.draw_submesh_skinned(mesh, submesh, material, model, tint, flags, &[]);
    }

    /// [`Renderer::draw_mesh_with`] for a skinned mesh: `joints` are the
    /// matrices its [`MeshData::skin`] indices refer to, each taking a joint
    /// from its bind pose to where it is now (joint world matrix times
    /// inverse bind matrix), in the mesh's own space. Every submesh is drawn.
    pub fn draw_skinned(
        &mut self,
        mesh: MeshId,
        material: MaterialId,
        model: &Mat4,
        tint: Color,
        flags: MeshFlags,
        joints: &[Mat4],
    ) {
        for submesh in 0..self.meshes.submesh_count(mesh) {
            self.draw_submesh_skinned(mesh, submesh, material, model, tint, flags, joints);
        }
    }

    /// Many copies of one submesh with one material, each at its own
    /// `models` matrix: queued together so the GPU draws them as one
    /// instanced call (less any out of view). For foliage, particles and
    /// anything else drawn by the hundred.
    pub fn draw_mesh_instances(
        &mut self,
        mesh: MeshId,
        submesh: usize,
        material: MaterialId,
        models: &[Mat4],
        tint: Color,
        flags: MeshFlags,
    ) {
        for model in models {
            self.draw_submesh_skinned(mesh, submesh, material, model, tint, flags, &[]);
        }
    }

    /// Mesh draw calls (batches of instances) and mesh instances in the
    /// last frame presented, before culling splits a batch.
    pub fn mesh_stats(&self) -> (usize, usize) {
        self.mesh_stats
    }

    /// How many instances each view culled on the GPU drew in the last
    /// frame: the camera's two occlusion phases, then each shadow map.
    /// Waits for the GPU; empty when the CPU culled.
    pub fn gpu_culled_instances(&self) -> Vec<u64> {
        self.meshes.culled_counts(&self.device, &self.queue)
    }

    /// Draw calls and instances the last frame's mesh passes recorded,
    /// after culling and batching.
    pub fn frame_stats(&self) -> mesh::DrawStats {
        self.frame_stats
    }

    /// One submesh of a skinned mesh: see [`Renderer::draw_skinned`]. Each
    /// call uploads `joints` again; they count towards
    /// [`MAX_JOINT_MATRICES`] a frame.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_submesh_skinned(
        &mut self,
        mesh: MeshId,
        submesh: usize,
        material: MaterialId,
        model: &Mat4,
        tint: Color,
        flags: MeshFlags,
        joints: &[Mat4],
    ) {
        let camera = self.meshes.camera(&self.camera3d.0, self.camera3d.1);
        let i = self.meshes.push(camera, mesh, model, tint, flags, joints);
        let (run, submesh) = (self.mesh_run, submesh as u32);
        if let Some(Batch::Meshes(last)) = self.batches.last_mut()
            && (last.run, last.mesh, last.submesh, last.material, last.end)
                == (run, mesh, submesh, material, i)
        {
            last.end = i + 1;
            return;
        }
        self.batches.push(Batch::Meshes(mesh::MeshDraw {
            run,
            mesh,
            submesh,
            material,
            start: i,
            end: i + 1,
        }));
    }

    /// Queues an ocean (see [`Ocean`]) in the current run of meshes, seen
    /// through the current [`Camera3D`]: drawn after the run's opaque meshes
    /// and before its transparent ones. One a frame; a second replaces the
    /// first.
    pub fn ocean(&mut self, ocean: Ocean) {
        self.ocean_detailed(ocean, OceanDetail::default());
    }

    /// [`Renderer::ocean`], with finer foam ([`OceanDetail`]).
    pub fn ocean_detailed(&mut self, ocean: Ocean, detail: OceanDetail) {
        let view = ocean::OceanView {
            view_projection: self.camera3d.0,
            eye: self.camera3d.1,
            far: self.shadow_camera.far,
            detail,
        };
        let run = self.mesh_run;
        let marker = self.meshes.set_ocean(&self.device, &self.queue, ocean, run, view);
        let material = self.default_material();
        self.batches.push(Batch::Meshes(mesh::MeshDraw {
            run,
            mesh: marker,
            submesh: 0,
            material,
            start: 0,
            end: 0,
        }));
    }

    /// Smooths the edges of meshes with [`MSAA_SAMPLES`]x multisampling
    /// (on by default). 2D is never affected.
    pub fn set_mesh_antialiasing(&mut self, on: bool) {
        self.meshes.set_antialiasing(&self.device, on, self.target.size());
    }

    /// Draws meshes at the world's resolution, one texel per world pixel,
    /// with hard edges, so 3D sits with 1x pixel art; off, at the screen's
    /// resolution. Turns antialiasing off.
    pub fn set_mesh_pixelated(&mut self, on: bool) {
        self.meshes.set_pixelated(&self.device, on, self.target.size());
    }

    /// Whether meshes are pixelated.
    pub fn mesh_pixelated(&self) -> bool {
        self.meshes.pixelated()
    }

    /// Whether mesh edges are smoothed.
    pub fn mesh_antialiasing(&self) -> bool {
        self.meshes.antialiasing()
    }

    /// Ends the current run of meshes: meshes queued after this are drawn
    /// over those before it, with a fresh depth buffer, as if something 2D
    /// had been queued between them. For layering groups of 3D.
    pub fn new_mesh_run(&mut self) {
        self.mesh_run = self.mesh_run.wrapping_add(1);
    }

    /// Which pass everything queued after this call lands in. Back to
    /// [`Layer::World`] each frame.
    pub fn set_layer(&mut self, layer: Layer) {
        self.layer = layer;
    }

    fn layer_batches(&mut self) -> &mut Vec<Batch> {
        match self.layer {
            Layer::World => &mut self.batches,
            Layer::Overlay => &mut self.overlay,
            Layer::Screen => &mut self.screen,
        }
    }

    /// Waits for the display's refresh to present when on, else presents as
    /// soon as a frame is ready (tearing is possible).
    pub fn set_vsync(&mut self, on: bool) {
        let mode = if on { wgpu::PresentMode::AutoVsync } else { wgpu::PresentMode::AutoNoVsync };
        if self.config.present_mode != mode {
            self.config.present_mode = mode;
            if let Some(surface) = &self.surface {
                surface.configure(&self.device, &self.config);
            }
        }
    }

    /// How everything queued after this call blends.
    pub fn set_blend(&mut self, blend: Blend) {
        self.blend = blend;
    }

    /// Queues a light for this frame, shifted by the current offset.
    pub fn light(&mut self, light: Light) {
        let s = self.draw_scale;
        let light = Light {
            x: light.x * s,
            y: light.y * s,
            radius: light.radius * s,
            height: light.height * s,
            ..light
        };
        self.post.push_light(light, self.offset.map(|v| v * s));
    }

    /// Sets how frames are lit and graded from now on.
    pub fn set_lighting(&mut self, lighting: Lighting) {
        self.post.lighting = lighting;
    }

    /// Sets the camera's post-processing from now on (depth of field,
    /// tonemapping, colour and lens effects): see [`CameraEffects`].
    pub fn set_camera_effects(&mut self, effects: CameraEffects) {
        self.post.effects = effects;
    }

    pub fn camera_effects(&self) -> CameraEffects {
        self.post.effects
    }

    /// The distance along the view depth of field takes the sprites,
    /// rectangles and lines queued after this call to be at (on the world
    /// layer, where at least half opaque), or `None` (the default, again each frame) to leave the
    /// depth under them as it is. For 2D depth of field, such as blurring
    /// parallax layers by their draw order.
    pub fn set_sprite_depth(&mut self, depth: Option<f32>) {
        self.sprite_depth = depth.map(|d| d.max(0.0));
    }

    /// Which layer the sprites queued after this call are on (scenery by
    /// default, again each frame). It only matters to lights that are kept to
    /// one layer with [`Renderer::set_light_layers`]. The frontmost sprite at
    /// a pixel decides, whether or not it has a material.
    pub fn set_sprite_layer(&mut self, layer: SpriteLayer) {
        self.sprite_layer = layer;
    }

    /// Which sprites the lights queued after this call reach: all by
    /// default, again each frame. A fire standing behind a 2.5D game's
    /// walkway can light the scenery one way and the figures in front of it
    /// another. Rectangles, fog and meshes count as scenery.
    pub fn set_light_layers(&mut self, layers: LightLayers) {
        self.post.light_layers = layers;
    }

    /// How much of the frame's glow (bloom, streaks, lens dirt and light
    /// shafts) lands on figures ([`SpriteLayer::Figures`]): all of it by
    /// default, again each frame. Glow is added over the whole picture, so a
    /// bright background washes out a dark figure in front of it. A smaller
    /// share from behind keeps him clear while the background glows as
    /// before, and a larger one from the side still lights the side of him
    /// facing a glow, fading across him. Fog and anything else drawn in front
    /// of a figure isn't glow, and covers him as ever.
    pub fn set_figure_glow(&mut self, glow: FigureGlow) {
        self.post.figure_glow = glow;
    }

    /// Multiplies the colour and alpha of the sprites queued after this
    /// call, on top of their tint: linear light, and the colour may pass 1.
    /// All ones by default, again each frame. For making a whole figure a
    /// little darker or brighter than its surroundings.
    pub fn set_sprite_gain(&mut self, gain: [f32; 4]) {
        self.sprite_gain = gain;
    }

    /// Shifts everything queued after this call, in world pixels. For
    /// screen shake now, and the camera later.
    pub fn set_offset(&mut self, x: f32, y: f32) {
        self.offset = [x, y];
    }

    /// Scales subsequent draw coordinates, sizes, lights and fog after the
    /// offset is applied. Reset to 1 each frame. Used by the editor camera.
    pub fn set_draw_scale(&mut self, scale: f32) {
        assert!(scale.is_finite() && scale > 0.0);
        self.draw_scale = scale;
    }

    /// Draws everything queued this frame and presents it.
    pub fn present(&mut self, clear: Color) {
        #[cfg(feature = "hooks")]
        if let Some(offscreen) = &self.offscreen {
            let (view, size) = (offscreen.view.clone(), offscreen.size);
            self.render_frame(clear, &view, size);
            return;
        }
        let Some(frame) = self.acquire() else {
            self.clear_queue();
            return;
        };
        let frame_view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.render_frame(clear, &frame_view, (self.config.width, self.config.height));
        let _t = reign_profile::scope("render: present");
        self.queue.present(frame);
    }

    /// The window's next texture, or `None` to skip this frame.
    fn acquire(&mut self) -> Option<wgpu::SurfaceTexture> {
        let _t = reign_profile::scope("render: wait for a window image");
        let surface = self.surface.as_ref()?;
        reign_profile::count("window width", f64::from(self.config.width));
        reign_profile::count("window height", f64::from(self.config.height));
        match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => Some(frame),
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
                surface.configure(&self.device, &self.config);
                Some(frame)
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                surface.configure(&self.device, &self.config);
                None
            }
            other => {
                log::debug!("skipping frame: {other:?}");
                None
            }
        }
    }

    /// Draws the queued world, post chain and overlay into `view`, `size`
    /// pixels, letterboxed at a whole-number scale, and submits it.
    fn render_frame(&mut self, clear: Color, view: &wgpu::TextureView, size: (u32, u32)) {
        if reign_profile::on() {
            timing::watch(&self.device, &self.queue);
        }
        let encoding = reign_profile::scope("render: encode");
        let uploading = reign_profile::scope("render: upload");
        self.mesh_stats = self.batches.iter().fold((0, 0), |(calls, n), b| match b {
            Batch::Meshes(d) => (calls + 1, n + (d.end - d.start) as usize),
            _ => (calls, n),
        });
        if self.rects.len() > self.rect_capacity {
            self.rect_capacity = self.rects.len().next_power_of_two();
            self.rect_buffer =
                create_instance_buffer::<RectInstance>(&self.device, self.rect_capacity);
        }
        self.queue.write_buffer(&self.rect_buffer, 0, bytemuck::cast_slice(&self.rects));
        if self.sprites.len() > self.sprite_capacity {
            self.sprite_capacity = self.sprites.len().next_power_of_two();
            self.sprite_buffer =
                create_instance_buffer::<SpriteInstance>(&self.device, self.sprite_capacity);
        }
        self.queue.write_buffer(&self.sprite_buffer, 0, bytemuck::cast_slice(&self.sprites));
        let dof = self.post.effects.depth_of_field;
        let fog = self.volumetric_fog.clone().filter(|f| f.is_active());
        let clouds = self.meshes.volumetric_clouds();
        // The frame-wide depth: depth of field blurs by it, volumetric fog
        // and clouds stop at it.
        let depth = dof.is_some() || fog.is_some() || clouds;
        let sprite_depths = depth
            && (self.sprite_depths.iter().any(|&d| d >= 0.0)
                || self.rect_depths.iter().any(|&d| d >= 0.0));
        if sprite_depths {
            let upload = |buffer: &mut Option<(wgpu::Buffer, usize)>, depths: &[f32]| {
                let needed = depths.len().max(1);
                if buffer.as_ref().is_none_or(|(_, capacity)| *capacity < needed) {
                    let capacity = needed.next_power_of_two();
                    *buffer =
                        Some((create_instance_buffer::<f32>(&self.device, capacity), capacity));
                }
                if let Some((buffer, _)) = buffer {
                    self.queue.write_buffer(buffer, 0, bytemuck::cast_slice(depths));
                }
            };
            upload(&mut self.sprite_depth_buffer, &self.sprite_depths);
            upload(&mut self.rect_depth_buffer, &self.rect_depths);
        }
        self.meshes.keep_depth = depth;
        self.meshes.volumetric_start =
            fog.as_ref().filter(|f| f.height_fog).map_or(0.0, |f| f.distance);
        self.fog.upload(&self.device, &self.queue);
        self.water.upload(&self.device, &self.queue);
        self.meshes.plan_shadows(&self.shadow_camera);
        self.meshes.plan_captures(&self.queue);
        self.merge_mesh_batches();
        // Before the upload: a cached cascade is sampled through the view
        // it was drawn with.
        let draws: Vec<mesh::MeshDraw> = self
            .batches
            .iter()
            .filter_map(|b| if let Batch::Meshes(d) = b { Some(*d) } else { None })
            .collect();
        self.meshes.plan_shadow_cache(&draws);
        self.meshes.upload(&self.device, &self.queue);
        drop(uploading);

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") });
        // The sun's shadow map, from every mesh this frame.
        let draws: Vec<mesh::MeshDraw> = self
            .batches
            .iter()
            .filter_map(|b| if let Batch::Meshes(d) = b { Some(*d) } else { None })
            .collect();
        self.meshes.cull_on_gpu(&self.device, &self.queue, &mut encoder, &draws);
        self.meshes.draw_shadows(&mut encoder, &draws);
        // Reflection probes due this frame: box mipmaps of what they saw,
        // then the GGX-prefiltered levels the shader reads.
        for layers in self.meshes.capture(&mut encoder, &draws) {
            let texture = self.meshes.probe_texture();
            self.mips.generate(&self.device, &mut encoder, texture, layers.clone());
            let (raw, filtered) = self.meshes.probe_prefilter();
            let source = prefilter::Source::Cube { view: raw, first_layer: layers.start };
            let size = (mesh::PROBE_SIZE, mesh::PROBE_SIZE);
            let levels = texture.mip_level_count();
            self.prefilter.run(&self.device, &mut encoder, source, size, levels, filtered, layers);
        }
        if depth {
            let settings = dof;
            let dof = self.dof.get_or_insert_with(|| {
                let stride = std::mem::size_of::<SpriteInstance>() as u64;
                dof::Dof::new(&self.device, &self.tex_layout, &SPRITE_ATTRS, stride)
            });
            let size = self.target.size();
            dof.begin(&self.device, &mut encoder, &self.target.view, size, settings);
        }
        // The world, in runs between water and meshes: each run of water is
        // drawn from a copy of everything before it, and each run of meshes
        // in a pass of its own with a fresh depth buffer. With depth of
        // field, each one's depth is written after it.
        let mut rest = &self.batches[..];
        let mut clear = Some(clear);
        let mut mesh_runs = 0;
        loop {
            let split =
                rest.iter().position(|b| matches!(b, Batch::Water { .. } | Batch::Meshes(_)));
            let run = &rest[..split.unwrap_or(rest.len())];
            if !run.is_empty() || clear.is_some() {
                let mut pass = begin_pass(&mut encoder, &self.target.view, clear, "world pass");
                self.draw_batches(&mut pass, run, false);
            }
            if sprite_depths {
                self.draw_sprite_depths(&mut encoder, run);
            }
            clear = None;
            let Some(i) = split else { break };
            rest = &rest[i..];
            match rest[0] {
                Batch::Water { start, end } => {
                    self.water.grab(&self.device, &mut encoder, &self.target.texture);
                    let mut pass = begin_pass(&mut encoder, &self.target.view, None, "water pass");
                    self.water.draw(&mut pass, start, end);
                    rest = &rest[1..];
                }
                Batch::Meshes(first) => {
                    let draws: Vec<mesh::MeshDraw> = rest
                        .iter()
                        .map_while(|b| match b {
                            Batch::Meshes(d) if d.run == first.run => Some(*d),
                            _ => None,
                        })
                        .collect();
                    self.meshes.render_run(
                        &self.device,
                        &self.queue,
                        &mut encoder,
                        &self.target.texture,
                        &self.target.view,
                        &draws,
                        mesh_runs,
                    );
                    if let (Some(dof), Some(view)) =
                        (self.dof.as_mut().filter(|d| d.on()), self.meshes.run_view(&draws))
                    {
                        let depth = self.meshes.run_depth();
                        dof.mesh_depth(&self.device, &self.queue, &mut encoder, depth, view);
                    }
                    mesh_runs += 1;
                    rest = &rest[draws.len()..];
                }
                _ => unreachable!("the world only stops for water and meshes"),
            }
        }
        // Volumetric clouds over the sky and whatever's behind them, then
        // nearer fog over those, before it's all blurred and bloomed.
        if clouds && let Some(depth) = self.dof.as_ref().and_then(|d| d.depth()) {
            let (frame_layout, frame) = self.meshes.frame_binding();
            let pass = self
                .clouds
                .get_or_insert_with(|| clouds::CloudPass::new(&self.device, frame_layout));
            let background = dof.unwrap_or_default().background_distance;
            pass.render(
                &self.device,
                &self.queue,
                &mut encoder,
                frame,
                depth,
                &self.target.view,
                self.target.size(),
                background,
            );
        }
        if let Some(settings) = &fog
            && let Some(depth) = self.dof.as_ref().and_then(|d| d.depth())
        {
            let (frame_layout, frame) = self.meshes.frame_binding();
            let pass = self
                .volumetric
                .get_or_insert_with(|| volumetric::Volumetric::new(&self.device, frame_layout));
            pass.render(
                &self.device,
                &self.queue,
                &mut encoder,
                frame,
                depth,
                &self.target.view,
                self.target.size(),
                settings,
                self.camera3d,
                self.meshes.wind(),
            );
        }
        if let Some(dof) = self.dof.as_mut().filter(|d| d.on()) {
            dof.render(&self.queue, &mut encoder, &self.target.view, self.target.scale as f32);
        }
        {
            // What each pixel of the world is made of, for the lights: cleared
            // to "no maps", then the sprites again where they have them.
            let none = Color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
            let mut pass =
                begin_pass(&mut encoder, &self.target.material, Some(none), "material pass");
            if self.materials > 0 || self.figures {
                self.draw_materials(&mut pass);
            }
        }
        let viewport = integer_viewport(size.0, size.1);
        self.post.render(
            &self.device,
            &self.queue,
            &mut encoder,
            view,
            viewport,
            self.target.size(),
        );
        if !self.overlay.is_empty() {
            let mut pass = begin_pass(&mut encoder, view, None, "overlay pass");
            let (x, y, w, h) = viewport;
            pass.set_viewport(x as f32, y as f32, w as f32, h as f32, 0.0, 1.0);
            self.draw_batches(&mut pass, &self.overlay, true);
        }
        if !self.screen.is_empty() {
            let mut pass = begin_pass(&mut encoder, view, None, "screen pass");
            pass.set_viewport(0.0, 0.0, size.0 as f32, size.1 as f32, 0.0, 1.0);
            self.draw_batches(&mut pass, &self.screen, true);
        }
        timing::resolve(&mut encoder);
        drop(encoding);
        {
            let _t = reign_profile::scope("render: submit");
            self.queue.submit([encoder.finish()]);
        }
        timing::submitted();
        self.clear_queue();
    }

    fn draw_batches(&self, pass: &mut wgpu::RenderPass, batches: &[Batch], overlay: bool) {
        let (rects, sprites) = if overlay {
            (&self.overlay_rect_pipelines, &self.overlay_sprite_pipelines)
        } else {
            (&self.rect_pipelines, &self.sprite_pipelines)
        };
        for batch in batches {
            match *batch {
                Batch::Rects { blend, start, end } => {
                    pass.set_pipeline(&rects[blend as usize]);
                    pass.set_vertex_buffer(0, self.rect_buffer.slice(..));
                    pass.draw(0..6, start..end);
                }
                Batch::Sprites { blend, texture, start, end } => {
                    pass.set_pipeline(&sprites[blend as usize]);
                    pass.set_bind_group(0, &self.textures[texture].bind_group, &[]);
                    pass.set_vertex_buffer(0, self.sprite_buffer.slice(..));
                    pass.draw(0..6, start..end);
                }
                Batch::Fog { start, end } => self.fog.draw(pass, start, end),
                Batch::Sky if !overlay => self.meshes.draw_sky(pass),
                Batch::Sky => {}
                // Water needs the world copied first, and meshes a depth
                // buffer: see `render_frame`.
                Batch::Water { .. } | Batch::Meshes(_) => {}
            }
        }
    }

    /// The depths of `batches`' sprites and rectangles that have one into
    /// depth of field's depth, in the order they were drawn.
    fn draw_sprite_depths(&self, encoder: &mut wgpu::CommandEncoder, batches: &[Batch]) {
        let (Some(dof), Some((sprite_depths, _)), Some((rect_depths, _))) =
            (&self.dof, &self.sprite_depth_buffer, &self.rect_depth_buffer)
        else {
            return;
        };
        if !batches.iter().any(|b| {
            matches!(
                b,
                Batch::Sprites { blend: Blend::Alpha, .. }
                    | Batch::Rects { blend: Blend::Alpha, .. }
            )
        }) {
            return;
        }
        let Some(mut pass) = dof.sprite_pass(encoder) else { return };
        // Which kind the pass is set up for, so runs of one kind bind once.
        let mut sprites = None;
        for batch in batches {
            match *batch {
                Batch::Sprites { blend: Blend::Alpha, texture, start, end } => {
                    if sprites != Some(true) {
                        pass.set_pipeline(dof.sprite_pipeline());
                        pass.set_vertex_buffer(0, self.sprite_buffer.slice(..));
                        pass.set_vertex_buffer(1, sprite_depths.slice(..));
                        sprites = Some(true);
                    }
                    pass.set_bind_group(0, &self.textures[texture].bind_group, &[]);
                    pass.draw(0..6, start..end);
                }
                Batch::Rects { blend: Blend::Alpha, start, end } => {
                    if sprites != Some(false) {
                        pass.set_pipeline(dof.rect_pipeline());
                        pass.set_vertex_buffer(0, self.rect_buffer.slice(..));
                        pass.set_vertex_buffer(1, rect_depths.slice(..));
                        sprites = Some(false);
                    }
                    pass.draw(0..6, start..end);
                }
                _ => {}
            }
        }
    }

    /// The world's sprites into the material target, in the order they were
    /// drawn, so the frontmost sprite at a pixel decides its material.
    /// Additive sprites (glows, flares) only add light and leave it alone;
    /// rectangles and fog are skipped.
    fn draw_materials(&self, pass: &mut wgpu::RenderPass) {
        pass.set_pipeline(&self.material_pipeline);
        pass.set_vertex_buffer(0, self.sprite_buffer.slice(..));
        for batch in &self.batches {
            if let Batch::Sprites { blend: Blend::Alpha, texture, start, end } = *batch {
                let t = &self.textures[texture];
                pass.set_bind_group(0, &t.bind_group, &[]);
                pass.set_bind_group(1, t.material.as_ref().unwrap_or(&self.default_material), &[]);
                pass.draw(0..6, start..end);
            }
        }
    }

    /// Groups each run's mesh draws by material, mesh and submesh, and
    /// moves their instances next to each other, so every object sharing a
    /// mesh and material is one instanced draw however the scene orders
    /// them. Depth testing makes a run's opaque order irrelevant, and its
    /// transparent instances are sorted by distance when drawn.
    fn merge_mesh_batches(&mut self) {
        let mut order: Vec<u32> = Vec::with_capacity(self.meshes.instance_count());
        let mut merged: Vec<Batch> = Vec::with_capacity(self.batches.len());
        let mut i = 0;
        let batches = std::mem::take(&mut self.batches);
        while i < batches.len() {
            let Batch::Meshes(first) = batches[i] else {
                merged.push(batches[i]);
                i += 1;
                continue;
            };
            let end = batches[i..]
                .iter()
                .position(|b| !matches!(b, Batch::Meshes(d) if d.run == first.run))
                .map_or(batches.len(), |n| i + n);
            let mut draws: Vec<mesh::MeshDraw> = batches[i..end]
                .iter()
                .filter_map(|b| if let Batch::Meshes(d) = b { Some(*d) } else { None })
                .collect();
            // Markers (an ocean) hold no instances: keep them first.
            for d in draws.iter().filter(|d| d.start == d.end) {
                merged.push(Batch::Meshes(*d));
            }
            draws.retain(|d| d.start != d.end);
            draws.sort_by_key(|d| (self.meshes.draw_key(d), d.mesh.0, d.submesh, d.start));
            let mut last: Option<mesh::MeshDraw> = None;
            for d in draws {
                let start = order.len() as u32;
                order.extend(d.start..d.end);
                let moved = mesh::MeshDraw { start, end: order.len() as u32, ..d };
                match &mut last {
                    Some(l)
                        if (l.mesh, l.submesh, l.material) == (d.mesh, d.submesh, d.material)
                            && l.end == moved.start =>
                    {
                        l.end = moved.end;
                    }
                    _ => {
                        if let Some(l) = last.take() {
                            merged.push(Batch::Meshes(l));
                        }
                        last = Some(moved);
                    }
                }
            }
            if let Some(l) = last {
                merged.push(Batch::Meshes(l));
            }
            // Within each draw, instances in view first, so culling leaves
            // one unbroken stretch to draw instead of many.
            for b in merged.iter().rev() {
                let Batch::Meshes(d) = b else { break };
                if d.run != first.run {
                    break;
                }
                let range = &mut order[d.start as usize..d.end as usize];
                range.sort_by_key(|&o| !self.meshes.visible_at(o));
            }
            i = end;
        }
        self.batches = merged;
        self.meshes.reorder(&order);
    }

    fn clear_queue(&mut self) {
        self.draw_scale = 1.0;
        self.blend = Blend::Alpha;
        self.layer = Layer::World;
        self.overlay.clear();
        self.screen.clear();
        self.post.clear_lights();
        self.rects.clear();
        self.sprites.clear();
        self.sprite_depths.clear();
        self.rect_depths.clear();
        self.sprite_depth = None;
        self.sprite_layer = SpriteLayer::default();
        self.sprite_gain = [1.0; 4];
        self.figures = false;
        self.post.light_layers = LightLayers::ALL;
        self.post.figure_glow = FigureGlow::ALL;
        self.fog.clear();
        self.water.clear();
        self.frame_stats = self.meshes.take_stats();
        self.meshes.clear();
        self.batches.clear();
    }
}

/// Access for hosts that draw the window themselves, such as an editor.
#[cfg(feature = "hooks")]
impl Renderer {
    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    /// The window's texture format; offscreen frames use it too.
    pub fn surface_format(&self) -> wgpu::TextureFormat {
        self.config.format
    }

    /// The window's size in physical pixels.
    pub fn surface_size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    /// A texture to draw whole frames into, `width` by `height` pixels.
    /// It can also be sampled, to show the frame inside another UI.
    pub fn create_offscreen(&self, width: u32, height: u32) -> Offscreen {
        let size = (width.max(1), height.max(1));
        let raw_format = self.config.format.remove_srgb_suffix();
        let view_formats: &[wgpu::TextureFormat] =
            if raw_format == self.config.format { &[] } else { &[raw_format] };
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offscreen frame"),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.config.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats,
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let raw_view = texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(raw_format),
            ..Default::default()
        });
        Offscreen { texture, view, raw_view, size }
    }

    /// Sends [`Renderer::present`] into `offscreen` instead of the window,
    /// letterboxed at a whole-number scale of its size, or back to the
    /// window with `None`. The window is then only drawn by
    /// [`Renderer::present_with`].
    pub fn set_offscreen(&mut self, offscreen: Option<Offscreen>) {
        self.offscreen = offscreen;
        self.fit_target();
    }

    pub fn offscreen(&self) -> Option<&Offscreen> {
        self.offscreen.as_ref()
    }

    /// The offscreen frame's pixels as last presented, four bytes each in
    /// its format's order, rows top to bottom; `None` without an offscreen.
    /// Waits for the GPU, so it is for tests and snapshots, not every frame.
    pub fn read_offscreen(&self) -> Option<Vec<u8>> {
        let o = self.offscreen.as_ref()?;
        Some(read_back(&self.device, &self.queue, &o.texture, o.size, 4))
    }

    /// Draws the window with `draw`, at its full resolution, and presents
    /// it. `draw` records into the encoder (the window texture and its size
    /// are given) and returns any command buffers that must be submitted
    /// before it, such as a UI library's buffer uploads.
    pub fn present_with(
        &mut self,
        draw: impl FnOnce(
            &wgpu::Device,
            &wgpu::Queue,
            &mut wgpu::CommandEncoder,
            &wgpu::TextureView,
            (u32, u32),
        ) -> Vec<wgpu::CommandBuffer>,
    ) {
        let Some(frame) = self.acquire() else { return };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("host frame") });
        let size = (self.config.width, self.config.height);
        let mut buffers = draw(&self.device, &self.queue, &mut encoder, &view, size);
        {
            let _t = reign_profile::scope("render: submit");
            buffers.push(encoder.finish());
            self.queue.submit(buffers);
        }
        let _t = reign_profile::scope("render: present");
        self.queue.present(frame);
    }
}

/// Largest whole-number scale of the view that fits the window, at least 1.
pub fn view_scale(width: u32, height: u32) -> u32 {
    (width / VIEW_WIDTH).min(height / VIEW_HEIGHT).max(1)
}

/// Where the target lands in the window, centred. Falls back to a fractional
/// fit when the window is smaller than the view.
pub fn integer_viewport(width: u32, height: u32) -> (u32, u32, u32, u32) {
    let scale = (width / VIEW_WIDTH).min(height / VIEW_HEIGHT);
    let (w, h) = if scale >= 1 {
        (VIEW_WIDTH * scale, VIEW_HEIGHT * scale)
    } else {
        let fit = (width as f32 / VIEW_WIDTH as f32).min(height as f32 / VIEW_HEIGHT as f32);
        (((VIEW_WIDTH as f32 * fit) as u32).max(1), ((VIEW_HEIGHT as f32 * fit) as u32).max(1))
    };
    ((width - w) / 2, (height - h) / 2, w, h)
}

fn create_target(device: &wgpu::Device, scale: u32) -> Target {
    let size = (VIEW_WIDTH * scale, VIEW_HEIGHT * scale);
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("world target"),
        size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: HDR_FORMAT,
        // Copied from when water is drawn.
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let material = material_target(device, size);
    Target { scale, texture, view, material }
}

/// Where the material pass draws: normals, masks and a has-maps flag.
fn material_target(device: &wgpu::Device, size: (u32, u32)) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("material target"),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: MATERIAL_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

/// The mipmapped copy of a loaded texture, if it has one.
fn mipped(textures: &[Texture], id: Option<TextureId>) -> Option<&wgpu::TextureView> {
    id.and_then(|t| textures.get(t.0)).and_then(|t| t.mipped.as_ref())
}

/// Uploads RGBA8 pixels as a texture and binds it with the pixel sampler.
fn texture_bind(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    rgba: &[u8],
    size: (u32, u32),
    format: wgpu::TextureFormat,
) -> wgpu::BindGroup {
    let view = upload_texture(device, queue, rgba, size, format);
    bind_texture(device, layout, &view, sampler)
}

/// Uploads RGBA8 pixels as a texture and returns a view of it.
pub(crate) fn upload_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    rgba: &[u8],
    size: (u32, u32),
    format: wgpu::TextureFormat,
) -> wgpu::TextureView {
    upload(device, queue, rgba, size, format).create_view(&wgpu::TextureViewDescriptor::default())
}

/// Uploads RGBA8 pixels as a texture that can be sampled and copied from.
fn upload(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    rgba: &[u8],
    (width, height): (u32, u32),
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    assert_eq!(rgba.len(), (width * height * 4) as usize, "RGBA8 data size");
    let size = wgpu::Extent3d { width, height, depth_or_array_layers: 1 };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("texture"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        size,
    );
    texture
}

impl Target {
    fn size(&self) -> (u32, u32) {
        (VIEW_WIDTH * self.scale, VIEW_HEIGHT * self.scale)
    }
}

#[cfg(any(test, feature = "hooks"))]
/// Copies a `width` x `height` texture with `bytes` bytes a pixel into
/// memory, rows packed. Waits for the GPU.
pub(crate) fn read_back(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    (width, height): (u32, u32),
    bytes: u32,
) -> Vec<u8> {
    let row = width * bytes;
    let padded = row.div_ceil(256) * 256;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: u64::from(padded * height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
    );
    queue.submit([encoder.finish()]);
    buffer.slice(..).map_async(wgpu::MapMode::Read, |result| result.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data = buffer.slice(..).get_mapped_range().expect("the buffer is mapped");
    let mut out = Vec::new();
    for y in 0..height {
        let start = (y * padded) as usize;
        out.extend_from_slice(&data[start..start + row as usize]);
    }
    out
}

/// A texture and the pixel sampler, for the upscale and sprite shaders.
pub(crate) fn bind_texture(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("texture bind group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
        ],
    })
}

/// A pass drawing into `view`, cleared to `clear` first, or drawing over
/// what's there with `None`.
pub(crate) fn begin_pass<'e>(
    encoder: &'e mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    clear: Option<Color>,
    label: &str,
) -> wgpu::RenderPass<'e> {
    begin_pass_linear(encoder, view, clear.map(Color::to_linear), label)
}

/// [`begin_pass`] with the clear colour already in linear light (and not
/// limited to 0..1, for HDR targets): for values that were converted, or
/// scaled, before they got here.
pub(crate) fn begin_pass_linear<'e>(
    encoder: &'e mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    clear: Option<[f32; 4]>,
    label: &str,
) -> wgpu::RenderPass<'e> {
    let load = match clear {
        Some([r, g, b, a]) => {
            wgpu::LoadOp::Clear(wgpu::Color { r: r as f64, g: g as f64, b: b as f64, a: a as f64 })
        }
        None => wgpu::LoadOp::Load,
    };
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

pub(crate) fn create_instance_buffer<T>(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("instances"),
        size: (capacity * std::mem::size_of::<T>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn create_rect_pipeline(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    blend: Blend,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("rect shader"),
        source: wgpu::ShaderSource::Wgsl(shaders::RECT.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("rect layout"),
        ..Default::default()
    });
    const ATTRS: [wgpu::VertexAttribute; 4] =
        wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32x2, 3 => Float32x4];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("rect pipeline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<RectInstance>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &ATTRS,
            })],
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(blend_state(blend)),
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

/// The sprite shader's vertex stage with a fragment stage that writes the
/// sprite's material instead of its colour: group 0 is the sprite's texture
/// (for its alpha), group 1 its material.
fn create_material_pipeline(
    device: &wgpu::Device,
    texture_layout: &wgpu::BindGroupLayout,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("material shader"),
        source: wgpu::ShaderSource::Wgsl(shaders::SPRITE_MATERIAL.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("material layout"),
        bind_group_layouts: &[Some(texture_layout), Some(texture_layout)],
        ..Default::default()
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("material pipeline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<SpriteInstance>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &SPRITE_ATTRS,
            })],
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: MATERIAL_FORMAT,
                // Replace: the frontmost sprite's material wins outright.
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

fn create_sprite_pipeline(
    device: &wgpu::Device,
    texture_layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
    blend: Blend,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("sprite shader"),
        source: wgpu::ShaderSource::Wgsl(shaders::SPRITE.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("sprite layout"),
        bind_group_layouts: &[Some(texture_layout)],
        ..Default::default()
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("sprite pipeline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<SpriteInstance>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &SPRITE_ATTRS,
            })],
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(blend_state(blend)),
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

fn blend_state(blend: Blend) -> wgpu::BlendState {
    match blend {
        Blend::Alpha => wgpu::BlendState::ALPHA_BLENDING,
        Blend::Add => wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::SrcAlpha,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        },
    }
}

/// The layout for one texture and a sampler, and the pixel sampler.
fn create_texture_binding(device: &wgpu::Device) -> (wgpu::BindGroupLayout, wgpu::Sampler) {
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("texture bindings"),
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
    // The target is already at screen scale, so art and the final copy are
    // sampled nearest to keep edges hard.
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("pixel sampler"),
        mag_filter: wgpu::FilterMode::Nearest,
        min_filter: wgpu::FilterMode::Nearest,
        ..Default::default()
    });
    (layout, sampler)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The world is drawn smaller and fills the same window.
    #[cfg(feature = "hooks")]
    #[test]
    fn render_scale_draws_a_smaller_world_into_the_same_window() {
        let size = (VIEW_WIDTH * 4, VIEW_HEIGHT * 4);
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let mut r = match pollster::block_on(Renderer::headless(size, format)) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("No GPU adapter available ({e}): skipping the render scale test");
                return;
            }
        };
        let mut look = |percent| {
            r.set_render_scale(percent);
            // Half the view red, the other half as it's cleared.
            let (w, h) = (VIEW_WIDTH as f32, VIEW_HEIGHT as f32);
            r.rect(0.0, 0.0, w / 2.0, h, Color::rgb8(255, 0, 0));
            r.present(Color::rgb8(0, 0, 255));
            let pixels = r.read_offscreen().expect("headless");
            let at = |x: u32, y: u32| {
                let i = ((y * size.0 + x) * 4) as usize;
                [pixels[i], pixels[i + 1], pixels[i + 2]]
            };
            let (x, y) = (size.0 / 4, size.1 / 2);
            (r.target.size(), at(x, y), at(x * 3, y))
        };
        let (full, red, blue) = look(100);
        assert_eq!(full, size);
        assert!(red[0] > 200 && red[2] < 60 && blue[2] > 200 && blue[0] < 60, "{red:?} {blue:?}");
        for (percent, scale) in [(75, 3), (65, 3), (50, 2), (25, 1), (1, 1)] {
            let (target, r, b) = look(percent);
            assert_eq!(target, (VIEW_WIDTH * scale, VIEW_HEIGHT * scale), "at {percent}%");
            assert_eq!((r, b), (red, blue), "the picture at {percent}%");
        }
    }

    /// egui wants a texture of plain bytes, so the editor must be able to
    /// view the sRGB frame as non-sRGB without a validation error.
    #[cfg(feature = "hooks")]
    #[test]
    fn offscreen_has_a_non_srgb_view_of_the_srgb_frame() {
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let renderer = match pollster::block_on(Renderer::headless((16, 16), format)) {
            Ok(renderer) => renderer,
            Err(e) => {
                eprintln!("No GPU adapter available ({e}): skipping the offscreen view test");
                return;
            }
        };
        let scope = renderer.device().push_error_scope(wgpu::ErrorFilter::Validation);
        let offscreen = renderer.create_offscreen(16, 16);
        assert!(pollster::block_on(scope.pop()).is_none(), "a validation error");
        assert_eq!(offscreen.texture.format(), format);
        // Both views are of the one texture, so drawing into `view` shows in
        // `raw_view`.
        assert_eq!(offscreen.view.texture().format(), offscreen.raw_view.texture().format());
    }

    #[test]
    fn crimson_sprite_shader_validates_for_world_and_overlay_pipelines() {
        pollster::block_on(async {
            let Ok((device, _)) = crate::shared_device() else {
                eprintln!("No GPU adapter available for sprite pipeline validation");
                return;
            };
            let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let (layout, _) = create_texture_binding(&device);
            for format in [HDR_FORMAT, wgpu::TextureFormat::Rgba8UnormSrgb] {
                for blend in [Blend::Alpha, Blend::Add] {
                    let _ = create_sprite_pipeline(&device, &layout, format, blend);
                }
            }
            // The material pass and the light pass that reads its result.
            let _ = create_material_pipeline(&device, &layout);
            let _ = post::light_pipeline(&device, &layout);
            assert!(scope.pop().await.is_none(), "sprite shader or instance layout is invalid");
        });
    }

    /// A device with no window, or `None` where there is no GPU to test on.
    fn gpu() -> Option<(wgpu::Device, wgpu::Queue)> {
        let shared = shared_device();
        if let Err(e) = &shared {
            eprintln!("No GPU adapter available: skipping a rendering test ({e})");
        }
        shared.ok()
    }

    fn half(bits: u16) -> f32 {
        let sign = if bits >> 15 == 1 { -1.0 } else { 1.0 };
        let (exp, man) = (i32::from((bits >> 10) & 0x1f), f32::from(bits & 0x3ff));
        sign * match exp {
            0 => man * 2f32.powi(-24),
            31 => f32::INFINITY,
            e => (1.0 + man / 1024.0) * 2f32.powi(e - 15),
        }
    }

    /// The light shader's formula, on the CPU: one light, one pixel's material.
    fn expected(at: (f32, f32), light: (f32, f32, f32, f32), material: [u8; 4]) -> f32 {
        let (cx, cy, radius, height) = light;
        let (lx, ly) = ((at.0 - cx) / radius, (at.1 - cy) / radius);
        let d2 = lx * lx + ly * ly;
        let edge = (1.0 - d2).clamp(0.0, 1.0);
        let falloff = edge * edge / (1.0 + 8.0 * d2);
        if material[3] < 128 {
            return falloff;
        }
        let nx = f32::from(material[0]) / 255.0 * 2.0 - 1.0;
        let ny = f32::from(material[1]) / 255.0 * 2.0 - 1.0;
        let nz = (1.0 - nx * nx - ny * ny).max(0.0).sqrt();
        let (tx, ty, tz) = (cx - at.0, -(cy - at.1), height);
        let len = (tx * tx + ty * ty + tz * tz).sqrt();
        let facing = ((nx * tx + ny * ty + nz * tz) / len).max(0.0);
        falloff * facing * f32::from(material[2]) / 255.0
    }

    #[test]
    fn a_rim_light_behind_lights_only_mapped_edges_that_turn_to_it() {
        let Some((device, queue)) = gpu() else { return };
        let (layout, sampler) = create_texture_binding(&device);
        // Top half mapped: facing right left of x 320, facing left right of
        // it, and flat (facing the viewer) in a band. Bottom half unmapped.
        let (w, h) = (VIEW_WIDTH, VIEW_HEIGHT);
        let material_at = |x: u32, y: u32| -> [u8; 4] {
            if y >= 180 {
                [0, 0, 0, 0]
            } else if (40..60).contains(&y) {
                [128, 128, 255, 255]
            } else if (120..140).contains(&y) {
                // Turned away from the middle on both sides.
                if x < 320 { [26, 128, 255, 255] } else { [230, 128, 255, 255] }
            } else if x < 320 {
                [230, 128, 255, 255]
            } else {
                [26, 128, 255, 255]
            }
        };
        let mut pixels = Vec::new();
        for y in 0..h {
            for x in 0..w {
                pixels.extend(material_at(x, y));
            }
        }
        let material =
            texture_bind(&device, &queue, &layout, &sampler, &pixels, (w, h), MATERIAL_FORMAT);
        let target = post::hdr_target_texture(&device, (w, h));
        let view = target.create_view(&Default::default());
        let pipeline = post::light_pipeline(&device, &layout);
        // One rim light behind, over the middle; one over the unmapped half.
        let mut bytes = Vec::new();
        for (x, y) in [(320.0f32, 110.0f32), (320.0, 270.0)] {
            // Shallow: beside the sprites more than behind them.
            bytes.extend(post::light_instance_bytes([x, y], 200.0, -8.0, [1.0, 1.0, 1.0, 1.0]));
        }
        let buffer = create_instance_buffer::<[f32; 8]>(&device, 2);
        queue.write_buffer(&buffer, 0, &bytes);
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = begin_pass(&mut encoder, &view, Some(Color::BLACK), "test rim pass");
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &material, &[]);
            pass.set_vertex_buffer(0, buffer.slice(..));
            pass.draw(0..6, 0..2);
        }
        queue.submit([encoder.finish()]);
        let out = read_back(&device, &queue, &target, (w, h), 8);
        let red = |x: u32, y: u32| {
            let i = ((y * w + x) * 8) as usize;
            half(u16::from_le_bytes([out[i], out[i + 1]]))
        };
        // Edges turned towards the light catch it, from either side.
        assert!(red(280, 110) > 0.02, "facing it from the left: {}", red(280, 110));
        assert!(red(360, 110) > 0.02, "facing it from the right: {}", red(360, 110));
        // Turned away, flat to the viewer, or unmapped: nothing.
        assert!(red(280, 130) < red(280, 110) * 0.3, "turned away: {}", red(280, 130));
        assert!(red(360, 130) < red(360, 110) * 0.3, "turned away: {}", red(360, 130));
        assert!(red(300, 50) < 0.001, "a flat surface gets no rim: {}", red(300, 50));
        assert!(red(320, 270) < 0.001, "unmapped pixels get no rim: {}", red(320, 270));
        // Its glow (for light wrap) is in the alpha, only where it lit.
        let glow = |x: u32, y: u32| {
            let i = ((y * w + x) * 8 + 6) as usize;
            half(u16::from_le_bytes([out[i], out[i + 1]]))
        };
        // (This test's target starts opaque: compare with what's unlit.)
        let none = glow(320, 270);
        assert!(glow(280, 110) > none + 0.02, "a lit edge glows: {}", glow(280, 110));
        assert!(glow(280, 130) - none < (glow(280, 110) - none) * 0.3, "turned away barely");
    }

    #[test]
    fn lights_shade_pixels_by_their_normal_and_mask_and_leave_the_rest_alone() {
        let Some((device, queue)) = gpu() else { return };
        let (layout, sampler) = create_texture_binding(&device);
        // A 640x360 material: the top half has maps, the bottom half none.
        let (w, h) = (VIEW_WIDTH, VIEW_HEIGHT);
        let facing_right = [204u8, 128, 255, 255];
        let material_at = |x: u32, y: u32| -> [u8; 4] {
            if y >= 180 {
                [0, 0, 0, 0]
            } else if !(100..160).contains(&x) {
                facing_right
            } else if x < 140 {
                [204, 128, 0, 255]
            } else {
                [128, 128, 128, 255]
            }
        };
        let mut pixels = Vec::new();
        for y in 0..h {
            for x in 0..w {
                pixels.extend(material_at(x, y));
            }
        }
        let material =
            texture_bind(&device, &queue, &layout, &sampler, &pixels, (w, h), MATERIAL_FORMAT);
        let target = post::hdr_target_texture(&device, (w, h));
        let view = target.create_view(&Default::default());
        let pipeline = post::light_pipeline(&device, &layout);
        // One light over the top half, one over the bottom half.
        let lights = [(160.0f32, 90.0f32), (160.0, 270.0)];
        let mut bytes = Vec::new();
        for (x, y) in lights {
            bytes.extend(post::light_instance_bytes([x, y], 100.0, 24.0, [1.0, 1.0, 1.0, 1.0]));
        }
        let buffer = create_instance_buffer::<[f32; 8]>(&device, 2);
        queue.write_buffer(&buffer, 0, &bytes);
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = begin_pass(&mut encoder, &view, Some(Color::BLACK), "test light pass");
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &material, &[]);
            pass.set_vertex_buffer(0, buffer.slice(..));
            pass.draw(0..6, 0..2);
        }
        queue.submit([encoder.finish()]);
        let out = read_back(&device, &queue, &target, (w, h), 8);
        let red = |x: u32, y: u32| {
            let i = ((y * w + x) * 8) as usize;
            half(u16::from_le_bytes([out[i], out[i + 1]]))
        };
        // (pixel, which light) pairs: under the light, toward it, away from
        // it, through a zero mask, through half a mask, and unmapped.
        let cases = [
            ((160, 90), 0),
            ((90, 90), 0),
            ((120, 60), 0),
            ((150, 100), 0),
            ((110, 90), 0),
            ((200, 90), 0),
            ((200, 270), 1),
            ((120, 250), 1),
        ];
        for ((x, y), which) in cases {
            let (lx, ly) = lights[which];
            let want = expected(
                (x as f32 + 0.5, y as f32 + 0.5),
                (lx, ly, 100.0, 24.0),
                material_at(x, y),
            );
            let got = red(x, y);
            assert!(
                (got - want).abs() < 0.01 + want * 0.02,
                "pixel ({x}, {y}): got {got}, want {want}"
            );
        }
        // The cases mean what they say.
        assert!(red(200, 90) < 0.001, "a surface facing away gets nothing");
        assert!(red(110, 90) < 0.001, "a zero mask gets nothing");
        assert!(red(90, 90) > 0.03, "a surface facing the light is lit: {}", red(90, 90));
        let flat_unmapped = red(200, 270);
        assert!(
            (flat_unmapped - 0.309).abs() < 0.01,
            "unmapped pixels get the plain disc: {flat_unmapped}"
        );
        assert!(red(150, 100) < red(160, 90), "half a mask is dimmer than the light's own spot");
    }

    #[test]
    fn the_material_pass_writes_the_frontmost_sprites_material_and_skips_clear_pixels() {
        let Some((device, queue)) = gpu() else { return };
        let (layout, sampler) = create_texture_binding(&device);
        let pipeline = create_material_pipeline(&device, &layout);
        let (w, h) = (VIEW_WIDTH, VIEW_HEIGHT);
        // Sprite A: 2x2 texels, the bottom-left one see-through, with a material.
        let a_pixels: Vec<u8> = vec![
            255, 0, 0, 255, 255, 0, 0, 255, //
            255, 0, 0, 0, 255, 0, 0, 255,
        ];
        let a_color =
            texture_bind(&device, &queue, &layout, &sampler, &a_pixels, (2, 2), TEXTURE_FORMAT);
        let a_material = texture_bind(
            &device,
            &queue,
            &layout,
            &sampler,
            &[200, 100, 50, 255].repeat(4),
            (2, 2),
            MATERIAL_FORMAT,
        );
        // Sprite B: opaque, with no material of its own.
        let b_color = texture_bind(
            &device,
            &queue,
            &layout,
            &sampler,
            &[0, 255, 0, 255].repeat(4),
            (2, 2),
            TEXTURE_FORMAT,
        );
        let none = texture_bind(
            &device,
            &queue,
            &layout,
            &sampler,
            &[0, 0, 0, 0],
            (1, 1),
            MATERIAL_FORMAT,
        );
        let sprite = |x: f32, y: f32| SpriteInstance {
            pos: [x, y],
            size: [4.0, 4.0],
            uv_min: [0.0, 0.0],
            uv_max: [1.0, 1.0],
            color: [1.0; 4],
            crimson: [0.0; 2],
            sway: 0.0,
            turn: UNTURNED,
            pivot: [0.0; 2],
            layer: 0.0,
        };
        let instances = [sprite(10.0, 10.0), sprite(12.0, 10.0)];
        let buffer = create_instance_buffer::<SpriteInstance>(&device, 2);
        queue.write_buffer(&buffer, 0, bytemuck::cast_slice(&instances));
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test material target"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: MATERIAL_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let clear = Color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
            let mut pass = begin_pass(&mut encoder, &view, Some(clear), "test material pass");
            pass.set_pipeline(&pipeline);
            pass.set_vertex_buffer(0, buffer.slice(..));
            pass.set_bind_group(0, &a_color, &[]);
            pass.set_bind_group(1, &a_material, &[]);
            pass.draw(0..6, 0..1);
            pass.set_bind_group(0, &b_color, &[]);
            pass.set_bind_group(1, &none, &[]);
            pass.draw(0..6, 1..2);
        }
        queue.submit([encoder.finish()]);
        let out = read_back(&device, &queue, &target, (w, h), 4);
        let px = |x: u32, y: u32| {
            let i = ((y * w + x) * 4) as usize;
            [out[i], out[i + 1], out[i + 2], out[i + 3]]
        };
        assert_eq!(px(10, 10), [200, 100, 50, 255], "A's material where only A is");
        assert_eq!(px(11, 11), [200, 100, 50, 255]);
        assert_eq!(px(10, 12), [0, 0, 0, 0], "A's see-through texel writes nothing");
        assert_eq!(px(13, 10), [0, 0, 0, 0], "B drawn later wins: no maps, the old light");
        assert_eq!(px(15, 11), [0, 0, 0, 0]);
        assert_eq!(px(20, 20), [0, 0, 0, 0], "untouched pixels have none");
    }

    /// A frame drawn headless at 640x360 by `draw`, read back as sRGB bytes.
    #[cfg(feature = "hooks")]
    fn frame(draw: impl FnOnce(&mut Renderer)) -> Option<Vec<u8>> {
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let mut renderer =
            match pollster::block_on(Renderer::headless((VIEW_WIDTH, VIEW_HEIGHT), format)) {
                Ok(renderer) => renderer,
                Err(e) => {
                    eprintln!("No GPU adapter available ({e}): skipping a 3D test");
                    return None;
                }
            };
        let scope = renderer.device().push_error_scope(wgpu::ErrorFilter::Validation);
        draw(&mut renderer);
        renderer.present(Color::rgb8(0, 0, 255));
        assert!(pollster::block_on(scope.pop()).is_none(), "a validation error");
        renderer.read_offscreen()
    }

    /// Which of red, green and blue is strongest at a pixel.
    #[cfg(feature = "hooks")]
    fn dominant(frame: &[u8], x: u32, y: u32) -> char {
        let i = ((y * VIEW_WIDTH + x) * 4) as usize;
        let [r, g, b] = [frame[i], frame[i + 1], frame[i + 2]];
        if r > g && r > b {
            'r'
        } else if g > r && g > b {
            'g'
        } else {
            'b'
        }
    }

    #[cfg(feature = "hooks")]
    fn camera() -> Camera3D {
        Camera3D { eye: Vec3::new(0.0, 0.0, 5.0), target: Vec3::ZERO, ..Default::default() }
    }

    #[cfg(feature = "hooks")]
    #[test]
    fn a_mesh_is_drawn_where_the_camera_sees_it() {
        let Some(f) = frame(|r| {
            let cube = r.load_mesh(&MeshData::cube(2.0));
            r.set_camera3d(&camera());
            r.mesh(cube, &Mat4::rotation_y(0.4), Color::rgb8(255, 0, 0));
        }) else {
            return;
        };
        assert_eq!(dominant(&f, 320, 180), 'r', "the cube in the middle");
        assert_eq!(dominant(&f, 5, 5), 'b', "the clear colour round it");
    }

    #[cfg(feature = "hooks")]
    #[test]
    fn meshes_in_one_run_hide_each_other_by_depth_not_order() {
        let Some(f) = frame(|r| {
            let cube = r.load_mesh(&MeshData::cube(1.0));
            r.set_camera3d(&camera());
            // The near cube first: the far one, drawn later, stays behind it.
            r.mesh(cube, &Mat4::translation(Vec3::new(0.0, 0.0, 1.0)), Color::rgb8(0, 255, 0));
            let far = Mat4::translation(Vec3::new(0.0, 0.0, -3.0)) * Mat4::scale(Vec3::ONE * 4.0);
            r.mesh(cube, &far, Color::rgb8(255, 0, 0));
        }) else {
            return;
        };
        assert_eq!(dominant(&f, 320, 180), 'g', "the near cube in front");
        assert_eq!(dominant(&f, 320 + 90, 180), 'r', "the far cube round it");
    }

    #[cfg(feature = "hooks")]
    #[test]
    fn a_new_mesh_run_draws_over_the_last_whatever_the_depth() {
        let Some(f) = frame(|r| {
            let cube = r.load_mesh(&MeshData::cube(1.0));
            r.set_camera3d(&camera());
            r.mesh(cube, &Mat4::translation(Vec3::new(0.0, 0.0, 1.0)), Color::rgb8(255, 0, 0));
            r.new_mesh_run();
            let far = Mat4::translation(Vec3::new(0.0, 0.0, -3.0)) * Mat4::scale(Vec3::ONE * 4.0);
            r.mesh(cube, &far, Color::rgb8(0, 255, 0));
        }) else {
            return;
        };
        assert_eq!(dominant(&f, 320, 180), 'g', "the later run in front");
    }

    /// The sRGB bytes at a pixel of a frame.
    #[cfg(feature = "hooks")]
    fn rgb(frame: &[u8], x: u32, y: u32) -> [u8; 3] {
        let i = ((y * VIEW_WIDTH + x) * 4) as usize;
        [frame[i], frame[i + 1], frame[i + 2]]
    }

    /// A white floor seen from above, filling the view, with only `lights`:
    /// no sun, no ambient.
    #[cfg(feature = "hooks")]
    fn lit_floor(lights: &[PointLight3D], material: MeshMaterial) -> Option<Vec<u8>> {
        frame(|r| {
            let floor = r.load_mesh(&MeshData::plane(40.0, 40.0));
            let m = r.create_material(&material);
            r.set_camera3d(&Camera3D {
                eye: Vec3::new(0.0, 10.0, 0.01),
                target: Vec3::ZERO,
                ..Default::default()
            });
            r.set_sun(Sun { intensity: 0.0, ambient: Color::BLACK, ..Sun::default() });
            for light in lights {
                r.light3d(light);
            }
            r.draw_mesh(floor, m, &Mat4::IDENTITY, Color::WHITE);
        })
    }

    #[cfg(feature = "hooks")]
    #[test]
    fn point_lights_light_what_is_in_range_and_spots_only_their_cone() {
        let point = PointLight3D {
            position: Vec3::new(0.0, 1.0, 0.0),
            color: Color::rgb8(255, 0, 0),
            intensity: 4.0,
            range: 3.0,
            spot: None,
            shadows: false,
        };
        let Some(f) = lit_floor(&[point], MeshMaterial::default()) else { return };
        let centre = rgb(&f, 320, 180);
        assert!(centre[0] > 100 && centre[1] < 20, "red under the light: {centre:?}");
        assert!(rgb(&f, 20, 20)[0] < 5, "dark past its range");

        // A spot pointing straight down with a narrow cone.
        let spot = PointLight3D {
            position: Vec3::new(0.0, 4.0, 0.0),
            range: 20.0,
            intensity: 40.0,
            spot: Some(Spot { direction: -Vec3::Y, inner_angle: 0.1, outer_angle: 0.15 }),
            ..point
        };
        let Some(f) = lit_floor(&[spot], MeshMaterial::default()) else { return };
        assert!(rgb(&f, 320, 180)[0] > 100, "lit inside the cone");
        assert!(rgb(&f, 320 + 120, 180)[0] < 5, "dark outside it");
    }

    #[cfg(feature = "hooks")]
    #[test]
    fn unlit_ignores_the_light_and_emission_glows_in_the_dark() {
        let unlit = MeshMaterial {
            shader: MeshShader::Unlit,
            base_color: Color::rgb8(0, 255, 0),
            ..MeshMaterial::default()
        };
        let Some(f) = lit_floor(&[], unlit) else { return };
        let c = rgb(&f, 320, 180);
        assert!(c[1] > 200 && c[0] < 30, "full green with no light at all: {c:?}");
        let glowing = MeshMaterial {
            base_color: Color::BLACK,
            emission: Color::rgb8(0, 0, 255),
            ..MeshMaterial::default()
        };
        let Some(f) = lit_floor(&[], glowing) else { return };
        assert!(rgb(&f, 320, 180)[2] > 200);
    }

    #[cfg(feature = "hooks")]
    #[test]
    fn base_maps_are_sampled_by_uv_with_tiling() {
        let Some(f) = frame(|r| {
            // 2x1 texels: red on the left, green on the right.
            let tex = r.load_texture(&[255, 0, 0, 255, 0, 255, 0, 255], 2, 1);
            let floor = r.load_mesh(&MeshData::plane(40.0, 40.0));
            let m = r.create_material(&MeshMaterial {
                shader: MeshShader::Unlit,
                base_map: Some(tex),
                pixelated: true,
                ..MeshMaterial::default()
            });
            r.set_camera3d(&Camera3D {
                eye: Vec3::new(0.0, 10.0, 0.01),
                target: Vec3::ZERO,
                ..Default::default()
            });
            r.draw_mesh(floor, m, &Mat4::IDENTITY, Color::WHITE);
        }) else {
            return;
        };
        // u runs along +x: left of centre is the red half, right the green.
        assert!(rgb(&f, 320 - 40, 180)[0] > 200);
        assert!(rgb(&f, 320 + 40, 180)[1] > 200);
    }

    #[cfg(feature = "hooks")]
    #[test]
    fn transparent_meshes_blend_and_clipped_ones_cut_out() {
        let half = MeshMaterial {
            shader: MeshShader::Unlit,
            base_color: Color::rgba8(255, 0, 0, 128),
            transparent: true,
            ..MeshMaterial::default()
        };
        let Some(f) = frame(|r| {
            let cube = r.load_mesh(&MeshData::cube(1.0));
            let m = r.create_material(&half);
            r.set_camera3d(&camera());
            r.draw_mesh(cube, m, &Mat4::IDENTITY, Color::WHITE);
        }) else {
            return;
        };
        let c = rgb(&f, 320, 180);
        // Half red over the blue clear colour.
        assert!(c[0] > 100 && c[2] > 100, "{c:?}");

        let clipped = MeshMaterial { transparent: false, alpha_clip: 0.6, ..half };
        let Some(f) = frame(|r| {
            let cube = r.load_mesh(&MeshData::cube(1.0));
            let m = r.create_material(&clipped);
            r.set_camera3d(&camera());
            r.draw_mesh(cube, m, &Mat4::IDENTITY, Color::WHITE);
        }) else {
            return;
        };
        assert_eq!(dominant(&f, 320, 180), 'b', "cut out entirely");
    }

    #[cfg(feature = "hooks")]
    #[test]
    fn double_sided_materials_show_the_backs_of_faces() {
        let draw = |double_sided| {
            frame(|r| {
                let floor = r.load_mesh(&MeshData::plane(40.0, 40.0));
                let m = r.create_material(&MeshMaterial {
                    shader: MeshShader::Unlit,
                    base_color: Color::rgb8(255, 0, 0),
                    double_sided,
                    ..MeshMaterial::default()
                });
                // From below: the floor's back.
                r.set_camera3d(&Camera3D {
                    eye: Vec3::new(0.0, -10.0, 0.01),
                    target: Vec3::ZERO,
                    ..Default::default()
                });
                r.draw_mesh(floor, m, &Mat4::IDENTITY, Color::WHITE);
            })
        };
        let (Some(one), Some(both)) = (draw(false), draw(true)) else { return };
        assert_eq!(dominant(&one, 320, 180), 'b', "culled");
        assert_eq!(dominant(&both, 320, 180), 'r', "drawn");
    }

    #[cfg(feature = "hooks")]
    #[test]
    fn the_sun_casts_shadows_unless_the_caster_opts_out() {
        let draw = |cast_shadows| {
            frame(|r| {
                let floor = r.load_mesh(&MeshData::plane(40.0, 40.0));
                let cube = r.load_mesh(&MeshData::cube(1.0));
                // Looking straight down; the sun straight down too, so the
                // cube's shadow lands right under it.
                r.set_camera3d(&Camera3D {
                    eye: Vec3::new(0.0, 10.0, 0.01),
                    target: Vec3::ZERO,
                    ..Default::default()
                });
                r.set_sun(Sun {
                    direction: -Vec3::Y,
                    ambient: Color::rgb8(20, 20, 20),
                    ..Sun::default()
                });
                let m = r.default_material();
                r.draw_mesh(floor, m, &Mat4::IDENTITY, Color::WHITE);
                // A thin slab high above the floor, drawn only into the
                // shadow map's view of the floor beneath: seen from the
                // camera it's small and in the middle.
                let slab = Mat4::translation(Vec3::new(3.0, 5.0, 0.0))
                    * Mat4::scale(Vec3::new(2.0, 0.1, 2.0));
                let flags = MeshFlags { cast_shadows, ..MeshFlags::default() };
                r.draw_mesh_with(cube, m, &slab, Color::WHITE, flags);
            })
        };
        let (Some(cast), Some(none)) = (draw(true), draw(false)) else { return };
        // The floor below the slab, seen past its edge, and open floor.
        let under = |f: &[u8]| u32::from(rgb(f, 320 + 90, 180)[0]);
        let open = u32::from(rgb(&cast, 320 - 120, 180)[0]);
        assert!(under(&cast) < open / 2, "in shadow: {} vs {open}", under(&cast));
        assert!(under(&none) > open * 9 / 10, "no shadow: {} vs {open}", under(&none));
    }

    #[cfg(feature = "hooks")]
    #[test]
    fn the_sky_shows_the_environment_above_and_below_the_horizon() {
        let Some(f) = frame(|r| {
            r.set_environment(Some(Environment {
                sky: Color::rgb8(0, 0, 255),
                horizon: Color::rgb8(0, 255, 0),
                ground: Color::rgb8(255, 0, 0),
                sun_size: 0.0,
                ..Environment::default()
            }));
            // Level, so the horizon is the middle row.
            r.set_camera3d(&Camera3D {
                eye: Vec3::ZERO,
                target: Vec3::new(0.0, 0.0, -1.0),
                ..Default::default()
            });
            r.sky();
        }) else {
            return;
        };
        assert_eq!(dominant(&f, 320, 2), 'b', "sky at the top");
        assert_eq!(dominant(&f, 320, 180), 'g', "horizon in the middle");
        assert_eq!(dominant(&f, 320, 357), 'r', "ground at the bottom");
        // Without an environment, nothing is drawn: the clear colour shows.
        let Some(f) = frame(|r| r.sky()) else { return };
        assert_eq!(dominant(&f, 320, 2), 'b');
        assert_eq!(dominant(&f, 320, 357), 'b');
    }

    #[cfg(feature = "hooks")]
    #[test]
    fn antialiasing_softens_mesh_edges_and_leaves_2d_exactly_alone() {
        let draw = |aa: bool| {
            frame(|r| {
                r.set_mesh_antialiasing(aa);
                assert_eq!(r.mesh_antialiasing(), aa);
                // 2D first: a pattern of stripes the meshes must not change.
                for i in 0..32 {
                    let c = if i % 2 == 0 {
                        Color::rgb8(200, 40, 90)
                    } else {
                        Color::rgb8(30, 160, 70)
                    };
                    r.rect(i as f32 * 3.0, 0.0, 3.0, 40.0, c);
                }
                let cube = r.load_mesh(&MeshData::cube(1.0));
                let flat = r.create_material(&MeshMaterial {
                    shader: MeshShader::Unlit,
                    base_color: Color::WHITE,
                    ..MeshMaterial::default()
                });
                r.set_camera3d(&camera());
                // Turned, so its edges are slanted.
                r.draw_mesh(cube, flat, &Mat4::rotation_z(0.4), Color::WHITE);
            })
        };
        let (Some(smooth), Some(hard)) = (draw(true), draw(false)) else { return };
        let row = |f: &[u8], y: u32| (0..96).map(|x| rgb(f, x, y)).collect::<Vec<_>>();
        assert_eq!(row(&smooth, 20), row(&hard, 20), "the 2D is untouched");
        // Across the cube's middle row: hard edges jump from the clear blue
        // straight to white; smooth ones pass through in-between colours.
        let between = |f: &[u8]| {
            (200..440)
                .map(|x| rgb(f, x, 180))
                .filter(|&[r, _, b]| r > 20 && r < 235 && b > 20)
                .count()
        };
        assert!(between(&smooth) >= 2, "blended edge pixels: {}", between(&smooth));
        assert_eq!(between(&hard), 0);
    }

    #[cfg(feature = "hooks")]
    #[test]
    fn far_textures_are_filtered_through_their_mipmaps_to_an_even_grey() {
        let Some(f) = frame(|r| {
            // A 2x2 checker repeated 400 times across a big floor.
            let checker = r.load_texture(
                &[0, 0, 0, 255, 255, 255, 255, 255, 255, 255, 255, 255, 0, 0, 0, 255],
                2,
                2,
            );
            let floor = r.load_mesh(&MeshData::plane(400.0, 400.0));
            let m = r.create_material(&MeshMaterial {
                shader: MeshShader::Unlit,
                base_map: Some(checker),
                tiling: [400.0, 400.0],
                ..MeshMaterial::default()
            });
            r.set_camera3d(&Camera3D {
                eye: Vec3::new(0.0, 1.0, 0.0),
                target: Vec3::new(0.0, 0.0, -20.0),
                ..Default::default()
            });
            r.draw_mesh(floor, m, &Mat4::IDENTITY, Color::WHITE);
        }) else {
            return;
        };
        // Well into the distance, where hundreds of checks share a pixel:
        // mipmapped, it's a steady mid grey, not black and white noise.
        let row: Vec<u8> = (100..540).map(|x| rgb(&f, x, 175)[0]).collect();
        let (lo, hi) = (*row.iter().min().unwrap(), *row.iter().max().unwrap());
        assert!(hi - lo < 40 && lo > 100, "a row from {lo} to {hi}");
    }

    #[cfg(feature = "hooks")]
    #[test]
    fn pixelated_meshes_are_drawn_in_whole_world_pixels() {
        // At 2x, a world pixel is a 2x2 block of screen pixels.
        let draw = |pixelated: bool| {
            let format = wgpu::TextureFormat::Rgba8UnormSrgb;
            let mut r = pollster::block_on(Renderer::headless((1280, 720), format)).ok()?;
            assert_eq!(r.scale(), 2);
            r.set_mesh_pixelated(pixelated);
            assert_eq!(r.mesh_pixelated(), pixelated);
            // 2D under the mesh, one screen pixel wide stripes: kept as is.
            for i in 0..40 {
                let c = if i % 2 == 0 { Color::rgb8(255, 0, 0) } else { Color::rgb8(0, 0, 255) };
                r.rect(i as f32 * 0.5, 0.0, 0.5, 10.0, c);
            }
            let cube = r.load_mesh(&MeshData::cube(1.0));
            let m = r.create_material(&MeshMaterial {
                shader: MeshShader::Unlit,
                ..MeshMaterial::default()
            });
            r.set_camera3d(&camera());
            r.draw_mesh(cube, m, &Mat4::rotation_z(0.4), Color::WHITE);
            r.present(Color::BLACK);
            r.read_offscreen()
        };
        let (Some(pixel), Some(smooth)) = (draw(true), draw(false)) else {
            eprintln!("No GPU adapter available: skipping a 3D test");
            return;
        };
        let at = |f: &[u8], x: u32, y: u32| {
            let i = ((y * 1280 + x) * 4) as usize;
            [f[i], f[i + 1], f[i + 2]]
        };
        // Over the cube's slanted edges, every 2x2 block is one colour when
        // pixelated, and not when it isn't.
        let uneven = |f: &[u8]| {
            (180..540)
                .step_by(2)
                .flat_map(|y| (400..880).step_by(2).map(move |x| (x, y)))
                .filter(|&(x, y)| {
                    let c = at(f, x, y);
                    [(1, 0), (0, 1), (1, 1)].iter().any(|&(dx, dy)| at(f, x + dx, y + dy) != c)
                })
                .count()
        };
        assert_eq!(uneven(&pixel), 0);
        assert!(uneven(&smooth) > 10, "{}", uneven(&smooth));
        // The fine 2D stripes come through either way.
        assert_ne!(at(&pixel, 0, 5), at(&pixel, 1, 5));
    }

    #[cfg(feature = "hooks")]
    #[test]
    fn spot_lights_cast_shadows_when_asked() {
        let draw = |shadows| {
            frame(|r| {
                let floor = r.load_mesh(&MeshData::plane(40.0, 40.0));
                let cube = r.load_mesh(&MeshData::cube(1.0));
                r.set_camera3d(&Camera3D {
                    eye: Vec3::new(0.0, 10.0, 0.01),
                    target: Vec3::ZERO,
                    ..Default::default()
                });
                // No sun or ambient: only the spot, straight down.
                r.set_sun(Sun { intensity: 0.0, ambient: Color::BLACK, ..Sun::default() });
                r.light3d(&PointLight3D {
                    position: Vec3::new(0.0, 6.0, 0.0),
                    intensity: 60.0,
                    range: 20.0,
                    spot: Some(Spot { direction: -Vec3::Y, inner_angle: 0.5, outer_angle: 0.6 }),
                    shadows,
                    ..PointLight3D::default()
                });
                let m = r.default_material();
                r.draw_mesh(floor, m, &Mat4::IDENTITY, Color::WHITE);
                // A slab between the light and the floor, off to one side so
                // the floor under it shows past its edge.
                let slab = Mat4::translation(Vec3::new(1.5, 3.0, 0.0))
                    * Mat4::scale(Vec3::new(1.0, 0.1, 1.0));
                r.draw_mesh(cube, m, &slab, Color::WHITE);
            })
        };
        let (Some(cast), Some(none)) = (draw(true), draw(false)) else { return };
        // The slab's shadow spreads out from the light: at twice its height
        // below, twice as far out, x 2.5..3.5 on the floor. The slab itself
        // covers about x 0.9..2.1 seen from the camera.
        let under = |f: &[u8]| u32::from(rgb(f, 320 + 94, 180)[0]);
        let open = u32::from(rgb(&cast, 320 - 94, 180)[0]);
        assert!(open > 60, "the spot lights the floor: {open}");
        assert!(under(&cast) < open / 3, "in its shadow: {} vs {open}", under(&cast));
        assert!(under(&none) > open * 8 / 10, "no shadow: {} vs {open}", under(&none));
    }

    #[cfg(feature = "hooks")]
    #[test]
    fn a_panorama_is_the_sky_and_lights_what_faces_it() {
        let Some(f) = frame(|r| {
            // 8x4: the top half blue (the sky), the bottom half red.
            let mut px = Vec::new();
            for y in 0..4 {
                for _ in 0..8 {
                    px.extend(if y < 2 { [0, 0, 255, 255] } else { [255, 0, 0, 255] });
                }
            }
            let pano = r.load_texture(&px, 8, 4);
            r.set_environment(Some(Environment {
                panorama: Some(pano),
                sun_size: 0.0,
                ..Environment::default()
            }));
            r.set_sun(Sun { intensity: 0.0, ..Sun::default() });
            r.set_camera3d(&Camera3D {
                eye: Vec3::ZERO,
                target: Vec3::new(0.0, 0.0, -1.0),
                ..Default::default()
            });
            r.sky();
            // A white floor below, facing up at the blue half.
            let floor = r.load_mesh(&MeshData::plane(400.0, 400.0));
            let m = r.create_material(&MeshMaterial { smoothness: 0.0, ..MeshMaterial::default() });
            r.draw_mesh(floor, m, &Mat4::translation(Vec3::new(0.0, -3.0, 0.0)), Color::WHITE);
        }) else {
            return;
        };
        assert_eq!(dominant(&f, 320, 5), 'b', "the panorama's top half overhead");
        assert_eq!(dominant(&f, 320, 350), 'b', "the floor lit from above, blue");
        let floor = rgb(&f, 320, 350);
        assert!(floor[0] < floor[2] / 2, "not lit by the red below: {floor:?}");
    }

    #[cfg(feature = "hooks")]
    #[test]
    fn point_lights_cast_shadows_in_every_direction() {
        let draw = |shadows| {
            frame(|r| {
                let floor = r.load_mesh(&MeshData::plane(40.0, 40.0));
                let cube = r.load_mesh(&MeshData::cube(1.0));
                r.set_camera3d(&Camera3D {
                    eye: Vec3::new(0.0, 10.0, 0.01),
                    target: Vec3::ZERO,
                    ..Default::default()
                });
                r.set_sun(Sun { intensity: 0.0, ambient: Color::BLACK, ..Sun::default() });
                r.light3d(&PointLight3D {
                    position: Vec3::new(0.0, 3.0, 0.0),
                    intensity: 30.0,
                    range: 20.0,
                    shadows,
                    ..PointLight3D::default()
                });
                let m = r.default_material();
                r.draw_mesh(floor, m, &Mat4::IDENTITY, Color::WHITE);
                // A slab level with the light's height, off to its +x side:
                // its shadow falls through the light's -y face onto the floor.
                let slab = Mat4::translation(Vec3::new(1.5, 1.5, 0.0))
                    * Mat4::scale(Vec3::new(1.0, 0.1, 1.0));
                r.draw_mesh(cube, m, &slab, Color::WHITE);
            })
        };
        let (Some(cast), Some(none)) = (draw(true), draw(false)) else { return };
        // From the light at height 3 past the slab (x 1..2 at height 1.5),
        // the shadow lands at x 2..4 on the floor; the slab itself covers
        // about x 1..2 seen from the camera (closer, so bigger: 0.9..1.8).
        let under = |f: &[u8]| u32::from(rgb(f, 320 + 94, 180)[0]);
        let open = u32::from(rgb(&cast, 320 - 94, 180)[0]);
        assert!(open > 40, "the light reaches the floor: {open}");
        assert!(under(&cast) < open / 3, "in its shadow: {} vs {open}", under(&cast));
        assert!(under(&none) > open * 8 / 10, "no shadow: {} vs {open}", under(&none));
    }

    #[cfg(feature = "hooks")]
    #[test]
    fn distance_fog_hides_far_meshes_and_leaves_near_ones() {
        let Some(f) = frame(|r| {
            r.set_environment(Some(Environment {
                fog: Some(DistanceFog {
                    color: Color::rgb8(0, 255, 0),
                    mode: FogMode::Linear { start: 6.0, end: 20.0 },
                }),
                ..Environment::default()
            }));
            r.set_camera3d(&camera());
            let cube = r.load_mesh(&MeshData::cube(1.0));
            let red = r.create_material(&MeshMaterial {
                shader: MeshShader::Unlit,
                base_color: Color::rgb8(255, 0, 0),
                ..MeshMaterial::default()
            });
            // One near (5 away), one far (35 away, past the fog's end).
            r.draw_mesh(cube, red, &Mat4::translation(Vec3::new(-1.0, 0.0, 0.0)), Color::WHITE);
            let far = Mat4::translation(Vec3::new(12.0, 0.0, -30.0)) * Mat4::scale(Vec3::ONE * 4.0);
            r.draw_mesh(cube, red, &far, Color::WHITE);
        }) else {
            return;
        };
        let near = rgb(&f, 320 - 62, 180);
        assert!(near[0] > 200 && near[1] < 30, "near: clear red {near:?}");
        let far = rgb(&f, 320 + 107, 180);
        assert!(far[1] > 200 && far[0] < 30, "far: all fog {far:?}");
    }

    #[cfg(feature = "hooks")]
    #[test]
    fn reflection_probes_show_what_is_round_them_even_out_of_view() {
        let draw = |probe: bool| {
            frame(|r| {
                r.set_environment(Some(Environment {
                    sky: Color::rgb8(0, 0, 255),
                    horizon: Color::rgb8(0, 0, 255),
                    ground: Color::rgb8(0, 0, 255),
                    sun_size: 0.0,
                    ..Environment::default()
                }));
                r.set_sun(Sun { intensity: 0.0, ..Sun::default() });
                r.set_camera3d(&camera());
                let ball = r.load_mesh(&MeshData::sphere(1.0, 32, 24));
                let cube = r.load_mesh(&MeshData::cube(1.0));
                let mirror = r.create_material(&MeshMaterial {
                    metallic: 1.0,
                    smoothness: 1.0,
                    ..MeshMaterial::default()
                });
                let red = r.create_material(&MeshMaterial {
                    shader: MeshShader::Unlit,
                    base_color: Color::rgb8(255, 0, 0),
                    double_sided: true,
                    ..MeshMaterial::default()
                });
                r.draw_mesh(ball, mirror, &Mat4::IDENTITY, Color::WHITE);
                // A wall behind the camera: never in view.
                let wall = Mat4::translation(Vec3::new(0.0, 0.0, 9.0))
                    * Mat4::scale(Vec3::new(40.0, 40.0, 0.5));
                r.draw_mesh(cube, red, &wall, Color::WHITE);
                if probe {
                    r.set_reflection_probe(
                        0,
                        Some(ReflectionProbe {
                            position: Vec3::new(0.0, 0.0, 2.0),
                            half_extents: Vec3::new(4.0, 4.0, 4.0),
                            ..ReflectionProbe::default()
                        }),
                    );
                }
            })
        };
        let (Some(with), Some(without)) = (draw(true), draw(false)) else { return };
        // The sphere's middle faces the camera, so it reflects what's
        // behind the camera.
        assert_eq!(dominant(&without, 320, 180), 'b', "the sky, with no probe");
        assert_eq!(dominant(&with, 320, 180), 'r', "the red wall, through the probe");
    }

    #[cfg(feature = "hooks")]
    #[test]
    fn rough_surfaces_reflect_a_prefiltered_blur_of_the_same_light() {
        let draw = |smoothness: f32| {
            frame(|r| {
                // Dark all round but a bright band overhead.
                let mut px = Vec::new();
                for y in 0..32 {
                    for _ in 0..64 {
                        px.extend(if y < 6 { [255, 255, 255, 255] } else { [10, 10, 10, 255] });
                    }
                }
                let pano = r.load_texture(&px, 64, 32);
                r.set_environment(Some(Environment {
                    panorama: Some(pano),
                    sun_size: 0.0,
                    ..Environment::default()
                }));
                r.set_sun(Sun { intensity: 0.0, ..Sun::default() });
                r.set_camera3d(&camera());
                let ball = r.load_mesh(&MeshData::sphere(1.5, 48, 32));
                let metal = r.create_material(&MeshMaterial {
                    metallic: 1.0,
                    smoothness,
                    ..MeshMaterial::default()
                });
                r.draw_mesh(ball, metal, &Mat4::IDENTITY, Color::WHITE);
            })
        };
        let (Some(sharp), Some(rough)) = (draw(1.0), draw(0.3)) else { return };
        // Down the sphere's middle column.
        let column = |f: &[u8]| (60..300).map(|y| rgb(f, 320, y)[0]).collect::<Vec<u8>>();
        let (a, b) = (column(&sharp), column(&rough));
        let bright = |c: &[u8]| c.iter().filter(|&&v| v > 230).count();
        let between = |c: &[u8]| c.iter().filter(|&&v| v > 40 && v < 200).count();
        assert!(bright(&b) < bright(&a), "rough: fewer pixels at full brightness");
        assert!(between(&b) > between(&a), "rough: a softer, wider fall-off");
        // Prefiltering spreads the light without losing it.
        let mean = |c: &[u8]| c.iter().map(|&v| f32::from(v)).sum::<f32>() / c.len() as f32;
        let (ma, mb) = (mean(&a), mean(&b));
        assert!(mb > ma * 0.6 && mb < ma * 1.6, "about as bright overall: {ma} vs {mb}");
    }

    #[cfg(feature = "hooks")]
    #[test]
    fn emission_and_occlusion_maps_shape_the_light() {
        // A floor seen from above, no sun, a white environment for ambient.
        let draw = |material: &dyn Fn(&mut Renderer) -> MeshMaterial| {
            frame(|r| {
                r.set_environment(Some(Environment {
                    sky: Color::WHITE,
                    horizon: Color::WHITE,
                    ground: Color::WHITE,
                    reflections: 0.0,
                    sun_size: 0.0,
                    ..Environment::default()
                }));
                r.set_sun(Sun { intensity: 0.0, ..Sun::default() });
                r.set_camera3d(&Camera3D {
                    eye: Vec3::new(0.0, 10.0, 0.01),
                    target: Vec3::ZERO,
                    ..Default::default()
                });
                let floor = r.load_mesh(&MeshData::plane(40.0, 40.0));
                let made = material(r);
                let m = r.create_material(&made);
                r.draw_mesh(floor, m, &Mat4::IDENTITY, Color::WHITE);
            })
        };
        // Emission: left half red, right half green, on a black surface.
        let Some(f) = draw(&|r| MeshMaterial {
            base_color: Color::BLACK,
            emission: Color::WHITE,
            emission_map: Some(r.load_texture(&[255, 0, 0, 255, 0, 255, 0, 255], 2, 1)),
            pixelated: true,
            ..MeshMaterial::default()
        }) else {
            return;
        };
        assert_eq!(dominant(&f, 320 - 40, 180), 'r');
        assert_eq!(dominant(&f, 320 + 40, 180), 'g');
        // Occlusion: a black map shuts out the ambient light, at full
        // strength only.
        let occluded = |strength: f32| {
            draw(&|r| MeshMaterial {
                occlusion_map: Some(r.load_data_texture(&[0, 0, 0, 255], 1, 1)),
                occlusion_strength: strength,
                ..MeshMaterial::default()
            })
        };
        let (Some(full), Some(none)) = (occluded(1.0), occluded(0.0)) else { return };
        assert!(rgb(&full, 320, 180)[0] < 10, "{:?}", rgb(&full, 320, 180));
        assert!(rgb(&none, 320, 180)[0] > 150, "{:?}", rgb(&none, 320, 180));
    }

    #[cfg(feature = "hooks")]
    #[test]
    fn overlapping_probes_blend_and_fill_in_for_the_sky() {
        let draw = |second: bool| {
            frame(|r| {
                r.set_environment(Some(Environment {
                    sky: Color::rgb8(0, 0, 255),
                    horizon: Color::rgb8(0, 0, 255),
                    ground: Color::rgb8(0, 0, 255),
                    sun_size: 0.0,
                    ..Environment::default()
                }));
                r.set_sun(Sun { intensity: 0.0, ..Sun::default() });
                r.set_camera3d(&camera());
                let ball = r.load_mesh(&MeshData::sphere(1.0, 32, 24));
                let cube = r.load_mesh(&MeshData::cube(1.0));
                let mirror = r.create_material(&MeshMaterial {
                    metallic: 1.0,
                    smoothness: 1.0,
                    ..MeshMaterial::default()
                });
                let red = r.create_material(&MeshMaterial {
                    shader: MeshShader::Unlit,
                    base_color: Color::rgb8(255, 0, 0),
                    double_sided: true,
                    ..MeshMaterial::default()
                });
                r.draw_mesh(ball, mirror, &Mat4::IDENTITY, Color::WHITE);
                let wall = Mat4::translation(Vec3::new(0.0, 0.0, 9.0))
                    * Mat4::scale(Vec3::new(40.0, 40.0, 0.5));
                r.draw_mesh(cube, red, &wall, Color::WHITE);
                // The sphere's front is 3 inside the box, half the blend
                // distance: this probe covers half.
                let probe = ReflectionProbe {
                    position: Vec3::new(0.0, 0.0, 2.0),
                    half_extents: Vec3::new(4.0, 4.0, 4.0),
                    blend_distance: 6.0,
                    ..ReflectionProbe::default()
                };
                r.set_reflection_probe(0, Some(probe));
                if second {
                    // A dark one over the same place fills the other half.
                    r.set_reflection_probe(1, Some(ReflectionProbe { intensity: 0.0, ..probe }));
                }
            })
        };
        let (Some(one), Some(two)) = (draw(false), draw(true)) else { return };
        let (a, b) = (rgb(&one, 320, 180), rgb(&two, 320, 180));
        assert!(a[0] > 60 && a[2] > 60, "half red probe, half blue sky: {a:?}");
        assert!(b[2] < a[2] / 3, "the second probe fills in for the sky: {b:?}");
        assert!(b[0] > 40, "the first still shows: {b:?}");
    }

    #[cfg(feature = "hooks")]
    #[test]
    fn skinned_meshes_follow_their_joints() {
        // A bar from y -1 to 1, its bottom on joint 0 and its top on joint 1.
        let mut bar = MeshData::default();
        bar.quad(
            [
                Vec3::new(-0.2, -1.0, 0.0),
                Vec3::new(0.2, -1.0, 0.0),
                Vec3::new(0.2, 1.0, 0.0),
                Vec3::new(-0.2, 1.0, 0.0),
            ],
            Vec3::Z,
        );
        bar.skin = vec![
            ([0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]),
            ([0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]),
            ([1, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]),
            ([1, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]),
        ];
        let draw = |joints: Vec<Mat4>| {
            frame(|r| {
                let mesh = r.load_mesh(&bar);
                let m = r.create_material(&MeshMaterial {
                    shader: MeshShader::Unlit,
                    base_color: Color::rgb8(255, 0, 0),
                    double_sided: true,
                    ..MeshMaterial::default()
                });
                r.set_camera3d(&camera());
                let flags = MeshFlags::default();
                r.draw_skinned(mesh, m, &Mat4::IDENTITY, Color::WHITE, flags, &joints);
            })
        };
        let rest = draw(vec![Mat4::IDENTITY, Mat4::IDENTITY]);
        // The top joint moved 1.5 to the right.
        let bent = draw(vec![Mat4::IDENTITY, Mat4::translation(Vec3::new(1.5, 0.0, 0.0))]);
        let (Some(rest), Some(bent)) = (rest, bent) else { return };
        // About 62 pixels a unit here. At y 0.72, 86% of the way up, the
        // bend has moved the bar about 1.29 units (80 pixels) right.
        let top = 180 - 45;
        assert_eq!(dominant(&rest, 320, top), 'r');
        assert_eq!(dominant(&bent, 320, top), 'b', "moved away");
        assert_eq!(dominant(&bent, 320 + 80, top), 'r', "to the right");
        // Near the bottom it has hardly moved.
        assert_eq!(dominant(&bent, 320, 180 + 58), 'r');
    }

    #[cfg(feature = "hooks")]
    #[test]
    fn two_d_between_meshes_starts_a_new_run_drawn_over_it() {
        let Some(f) = frame(|r| {
            let cube = r.load_mesh(&MeshData::cube(1.0));
            r.set_camera3d(&camera());
            r.mesh(cube, &Mat4::IDENTITY, Color::rgb8(255, 0, 0));
            r.rect(0.0, 0.0, VIEW_WIDTH as f32, VIEW_HEIGHT as f32, Color::rgb8(0, 255, 0));
            // Further away than the red cube, but queued after the rect.
            r.mesh(cube, &Mat4::translation(Vec3::new(0.0, 0.0, -6.0)), Color::rgb8(0, 0, 255));
        }) else {
            return;
        };
        assert_eq!(dominant(&f, 320, 180), 'b', "the later run over the rect");
        assert_eq!(dominant(&f, 320 + 60, 180), 'g', "the rect over the earlier run");
    }

    /// A grey cube on a grey floor, with or without ambient occlusion, and
    /// with the run antialiased, pixelated or neither.
    #[cfg(feature = "hooks")]
    fn cube_on_floor(occlusion: bool, antialiased: bool, pixelated: bool) -> Option<Vec<u8>> {
        frame(|r| {
            r.set_mesh_pixelated(pixelated);
            if !pixelated {
                r.set_mesh_antialiasing(antialiased);
            }
            let floor = r.load_mesh(&MeshData::plane(20.0, 20.0));
            let cube = r.load_mesh(&MeshData::cube(1.0));
            r.set_camera3d(&ao_camera());
            r.set_environment(Some(Environment {
                ambient_occlusion: occlusion.then(AmbientOcclusion::default),
                ..Environment::default()
            }));
            let grey = Color::rgb8(150, 150, 150);
            r.mesh(floor, &Mat4::IDENTITY, grey);
            r.mesh(cube, &Mat4::translation(Vec3::new(0.0, 0.5, 0.0)), grey);
        })
    }

    #[cfg(feature = "hooks")]
    fn ao_camera() -> Camera3D {
        Camera3D {
            eye: Vec3::new(0.0, 2.5, 4.0),
            target: Vec3::new(0.0, 0.3, 0.0),
            ..Default::default()
        }
    }

    /// Where a point in the world lands in a frame, in pixels.
    #[cfg(feature = "hooks")]
    fn pixel_of(p: Vec3) -> (u32, u32) {
        let ndc = ao_camera().view_projection(VIEW_ASPECT).transform_point(p);
        let x = (ndc.x * 0.5 + 0.5) * VIEW_WIDTH as f32;
        let y = (0.5 - ndc.y * 0.5) * VIEW_HEIGHT as f32;
        (x as u32, y as u32)
    }

    #[cfg(feature = "hooks")]
    #[test]
    fn ambient_occlusion_darkens_corners_and_leaves_open_ground_alone() {
        let brightness =
            |f: &[u8], (x, y): (u32, u32)| rgb(f, x, y).iter().map(|&c| u32::from(c)).sum::<u32>();
        // The floor just in front of the cube's front face, and open floor
        // well away from it.
        let corner = pixel_of(Vec3::new(0.0, 0.0, 0.56));
        let open = pixel_of(Vec3::new(-2.5, 0.0, 1.5));
        for (antialiased, pixelated) in [(true, false), (false, false), (false, true)] {
            let Some(off) = cube_on_floor(false, antialiased, pixelated) else { return };
            let Some(on) = cube_on_floor(true, antialiased, pixelated) else { return };
            let what = format!("antialiased {antialiased}, pixelated {pixelated}");
            let (c_off, c_on) = (brightness(&off, corner), brightness(&on, corner));
            assert!(
                c_on * 100 < c_off * 95,
                "the corner darkens ({what}): {c_off} without, {c_on} with"
            );
            let (o_off, o_on) = (brightness(&off, open), brightness(&on, open));
            assert!(o_on + 6 >= o_off, "open ground stays as it was ({what}): {o_off}, {o_on}");
            // The sky and the 2D round the meshes aren't touched at all.
            assert_eq!(rgb(&off, 320, 2), rgb(&on, 320, 2), "the background ({what})");
        }
    }

    /// Open ground seen from a camera looking dead level, as a first-person
    /// player does: its normal is square to the camera's forward, so it
    /// must be turned to face the camera by the ray to each point. Turned by
    /// the forward, it flipped with the depth's noise (more often with
    /// antialiasing) and the whole floor came out shut in and black.
    #[cfg(feature = "hooks")]
    #[test]
    fn ambient_occlusion_leaves_ground_seen_level_open() {
        let floor = |occlusion: bool, antialiased: bool| {
            frame(|r| {
                r.set_mesh_antialiasing(antialiased);
                let plane = r.load_mesh(&MeshData::plane(60.0, 60.0));
                r.set_camera3d(&Camera3D {
                    eye: Vec3::new(0.0, 1.6, 4.0),
                    target: Vec3::new(0.0, 1.6, -10.0),
                    near: 0.02,
                    far: 120.0,
                    ..Default::default()
                });
                r.set_environment(Some(Environment {
                    ambient_occlusion: occlusion.then(AmbientOcclusion::default),
                    ..Environment::default()
                }));
                r.mesh(plane, &Mat4::IDENTITY, Color::rgb8(150, 150, 150));
            })
        };
        for antialiased in [true, false] {
            let (Some(off), Some(on)) = (floor(false, antialiased), floor(true, antialiased))
            else {
                return;
            };
            // Every pixel of the floor's nearer half, below the horizon.
            let mut darkest = 100;
            for y in (VIEW_HEIGHT * 2 / 3..VIEW_HEIGHT).step_by(4) {
                for x in (0..VIEW_WIDTH).step_by(8) {
                    let sum = |f: &[u8]| rgb(f, x, y).iter().map(|&c| u32::from(c)).sum::<u32>();
                    let (o, n) = (sum(&off), sum(&on));
                    if o > 30 {
                        darkest = darkest.min(n * 100 / o);
                    }
                }
            }
            assert!(darkest >= 94, "antialiased {antialiased}: a floor pixel at {darkest}%");
        }
    }

    #[cfg(feature = "hooks")]
    #[test]
    fn ambient_occlusion_works_with_runs_transparency_and_probe_captures() {
        let Some(f) = frame(|r| {
            r.set_environment(Some(Environment {
                ambient_occlusion: Some(AmbientOcclusion::default()),
                ..Environment::default()
            }));
            r.set_camera3d(&camera());
            r.set_reflection_probe(0, Some(ReflectionProbe::default()));
            let cube = r.load_mesh(&MeshData::cube(1.0));
            let glass = r.create_material(&MeshMaterial {
                transparent: true,
                base_color: Color::rgba8(0, 255, 0, 128),
                ..MeshMaterial::default()
            });
            r.mesh(cube, &Mat4::translation(Vec3::new(0.0, 0.0, 1.0)), Color::rgb8(255, 0, 0));
            r.draw_mesh(cube, glass, &Mat4::translation(Vec3::new(0.0, 0.0, 2.0)), Color::WHITE);
            // A second run, on its own slot, and a run with only
            // transparency, which has nothing to occlude.
            r.new_mesh_run();
            let far = Mat4::translation(Vec3::new(0.0, 0.0, -3.0)) * Mat4::scale(Vec3::ONE * 4.0);
            r.mesh(cube, &far, Color::rgb8(0, 0, 255));
            r.new_mesh_run();
            let side = Mat4::translation(Vec3::new(2.0, 0.0, 0.0));
            r.draw_mesh(cube, glass, &side, Color::WHITE);
        }) else {
            return;
        };
        assert_eq!(dominant(&f, 320, 180), 'b', "the later run in front");
    }

    #[test]
    fn viewport_uses_whole_number_scale() {
        assert_eq!(integer_viewport(1920, 1080), (0, 0, 1920, 1080));
        assert_eq!(integer_viewport(2560, 1440), (0, 0, 2560, 1440));
        // 1440x900 fits 2x (1280x720), letterboxed.
        assert_eq!(integer_viewport(1440, 900), (80, 90, 1280, 720));
    }

    #[test]
    fn viewport_shrinks_below_view_size() {
        let (_, _, w, h) = integer_viewport(320, 180);
        assert_eq!((w, h), (320, 180));
    }

    #[test]
    fn target_scale_matches_common_screens() {
        assert_eq!(view_scale(1280, 720), 2);
        assert_eq!(view_scale(1920, 1080), 3);
        assert_eq!(view_scale(2560, 1440), 4);
        assert_eq!(view_scale(3840, 2160), 6);
        assert_eq!(view_scale(600, 300), 1);
    }
}
