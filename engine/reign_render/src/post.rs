//! Lighting and post effects, after Unity's URP 2D renderer.
//!
//! The world is drawn into an HDR target, and its sprites' normals and light
//! masks into a material target the same size. Lights are drawn into a light
//! map the same size, cleared to the ambient colour, shaded by what the
//! material target says about each pixel; the world is multiplied by it. Whatever ends up brighter than the threshold blooms through a
//! chain of half-size targets (dual-filter blur). Light shafts are a radial
//! blur of the bright parts around one light, usually the moon. The final
//! pass adds it all up, tone maps, grades and vignettes it into the window.

use crate::{Color, VIEW_HEIGHT, VIEW_WIDTH, shaders};

pub(crate) const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const INITIAL_LIGHT_CAPACITY: usize = 64;
/// Most bloom levels; fewer when the target is small.
const BLOOM_LEVELS: usize = 6;

/// A 2D point light, in world pixels. Brightens everything within `radius`,
/// softly, most at the centre. `intensity` above 1 overexposes into bloom.
///
/// Pixels of sprites that have a normal map (see
/// [`crate::Renderer::set_material`]) are shaded as if the light hung
/// `height` pixels in front of them, so surfaces facing it are brighter, and
/// receive light in proportion to their light mask. Other pixels get the
/// plain disc of light, whatever `height` is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Light {
    pub x: f32,
    pub y: f32,
    pub radius: f32,
    pub color: Color,
    pub intensity: f32,
    /// How far in front of the world the light is, in pixels. Negative is
    /// behind it: a rim light, which lights only sprites with normal maps
    /// ([`crate::Renderer::set_material`]), along their edges that turn
    /// towards it, and nothing else.
    pub height: f32,
}

impl Light {
    /// A height that lights a sprite's surface well up to a good way out.
    pub const DEFAULT_HEIGHT: f32 = 24.0;
}

/// The sprites a light reaches: see [`crate::Renderer::set_light_layers`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LightLayers {
    pub scenery: bool,
    pub figures: bool,
}

impl LightLayers {
    pub const ALL: LightLayers = LightLayers { scenery: true, figures: true };
    pub const SCENERY: LightLayers = LightLayers { scenery: true, figures: false };
    pub const FIGURES: LightLayers = LightLayers { scenery: false, figures: true };

    /// As the light shader reads them: 1 for scenery, 2 for figures, added.
    fn bits(self) -> f32 {
        f32::from(self.scenery) + 2.0 * f32::from(self.figures)
    }
}

/// How much of the frame's glow (bloom, streaks, lens dirt and light shafts)
/// lands on figures: see [`crate::Renderer::set_figure_glow`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FigureGlow {
    /// The share of a glow behind him, or from no side in particular.
    pub behind: f32,
    /// The share on the side of him facing a glow beside him.
    pub side: f32,
    /// How far across him that fades to `behind`, in view pixels.
    pub reach: f32,
}

impl FigureGlow {
    /// All of it, as on scenery.
    pub const ALL: FigureGlow = FigureGlow { behind: 1.0, side: 1.0, reach: 12.0 };
}

impl Default for FigureGlow {
    fn default() -> Self {
        FigureGlow::ALL
    }
}

impl Default for LightLayers {
    fn default() -> Self {
        LightLayers::ALL
    }
}

/// God rays streaming out from around one light.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shafts {
    /// Centre in world pixels.
    pub x: f32,
    pub y: f32,
    pub color: Color,
    pub strength: f32,
    /// How much of the light carries per step out along a ray, under 1.
    pub decay: f32,
    /// Only bright pixels within this many world pixels cast rays.
    pub reach: f32,
}

/// How the frame is lit and graded. The default leaves the art exactly as
/// drawn: white ambient, no bloom, no grading, just the vignette.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lighting {
    /// The light map before any light is added: what unlit areas get.
    pub ambient: Color,
    pub ambient_intensity: f32,
    pub exposure: f32,
    pub bloom: f32,
    /// Brightness where bloom starts, in linear light.
    pub bloom_threshold: f32,
    pub saturation: f32,
    /// Around mid grey.
    pub contrast: f32,
    /// Added into the shadows.
    pub lift: Color,
    /// Multiplies the highlights.
    pub gain: Color,
    pub vignette: f32,
    pub grain: f32,
    pub shafts: Option<Shafts>,
}

impl Default for Lighting {
    fn default() -> Self {
        Lighting {
            ambient: Color::WHITE,
            ambient_intensity: 1.0,
            exposure: 1.0,
            bloom: 0.0,
            bloom_threshold: 1.0,
            saturation: 1.0,
            contrast: 1.0,
            lift: Color::BLACK,
            gain: Color::WHITE,
            vignette: 0.55,
            grain: 0.0,
            shafts: None,
        }
    }
}

/// How the HDR frame is brought into the window's range, like URP's
/// Tonemapping override.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tonemapping {
    /// Leaves colours up to 0.8 as drawn and rolls brighter ones off
    /// softly: art keeps its exact colours. Reign's own.
    #[default]
    Soft,
    /// Clips at white.
    None,
    /// URP's Neutral: a gentle filmic curve that changes hues little.
    Neutral,
    /// ACES (Hill's fit): film-like contrast, highlights desaturate.
    Aces,
}

/// White balance, like URP's: shifts the colour of the light. 0 and 0 is
/// off.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WhiteBalance {
    /// -100 (cooler, bluer) to 100 (warmer, yellower).
    pub temperature: f32,
    /// -100 (greener) to 100 (more magenta).
    pub tint: f32,
}

/// Lens distortion, like URP's: barrel (positive) or pincushion (negative).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LensDistortion {
    /// -1 to 1; 0 is off.
    pub intensity: f32,
    /// Zooms the result: above 1 hides the edges barrel distortion pulls in.
    pub scale: f32,
}

impl Default for LensDistortion {
    fn default() -> Self {
        LensDistortion { intensity: 0.0, scale: 1.0 }
    }
}

/// The camera's post-processing, like URP's Volume overrides, for 2D and 3D
/// alike: depth of field, and the colour and lens effects on the whole
/// frame. The default changes nothing, and nothing off costs anything.
/// Bloom, grading and the vignette stay in [`Lighting`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraEffects {
    pub depth_of_field: Option<crate::DepthOfField>,
    pub tonemapping: Tonemapping,
    /// Colour fringes towards the edges, 0 to 1.
    pub chromatic_aberration: f32,
    pub white_balance: WhiteBalance,
    pub lens_distortion: LensDistortion,
    /// Multiplies the bloom's colour.
    pub bloom_tint: Color,
    /// Turns the camera about the view's centre, in degrees (positive is
    /// anticlockwise): a dutch angle. The world is zoomed in just enough
    /// that no edge shows; the overlay (HUD, menus) stays level.
    pub roll: f32,
    /// Horizontal streaks out of bright lights, like an anamorphic lens:
    /// their strength (0 for none; around 0.3 is noticeable).
    pub anamorphic: f32,
    /// The streaks' colour (anamorphic flares are usually cool).
    pub anamorphic_tint: Color,
    /// Smudges on the lens that bright light catches: their strength (0
    /// for none). They only show where the bloom is bright.
    pub lens_dirt: f32,
    /// Light wrap: rim lights (lights behind the sprites, negative
    /// height) also glow along the edges they catch, added over the art
    /// whatever its colour and caught by the bloom, so a bright light
    /// behind a figure bleeds round its outline. 0 is none; around 1 glows.
    pub light_wrap: f32,
}

impl Default for CameraEffects {
    fn default() -> Self {
        CameraEffects {
            depth_of_field: None,
            tonemapping: Tonemapping::Soft,
            chromatic_aberration: 0.0,
            white_balance: WhiteBalance::default(),
            lens_distortion: LensDistortion::default(),
            bloom_tint: Color::WHITE,
            roll: 0.0,
            anamorphic: 0.0,
            anamorphic_tint: Color::rgb8(150, 190, 255),
            lens_dirt: 0.0,
            light_wrap: 0.0,
        }
    }
}

/// White balance as one matrix on linear colour (rows): into the eye's
/// cone responses (LMS), scaled so `temperature` and `tint`'s white comes
/// out white, and back. URP's maths.
pub fn white_balance_matrix(balance: WhiteBalance) -> [[f32; 3]; 3] {
    const TO_LMS: [[f32; 3]; 3] = [
        [3.90405e-1, 5.49941e-1, 8.92632e-3],
        [7.08416e-2, 9.63172e-1, 1.35775e-3],
        [2.31082e-2, 1.28021e-1, 9.36245e-1],
    ];
    const FROM_LMS: [[f32; 3]; 3] = [
        [2.85847, -1.62879, -2.48910e-2],
        [-2.10182e-1, 1.15820, 3.24281e-4],
        [-4.18120e-2, -1.18169e-1, 1.06867],
    ];
    let (t1, t2) = (balance.temperature / 65.0, balance.tint / 65.0);
    // The reference white's CIE xy, along the daylight locus.
    let x = 0.31271 - t1 * if t1 < 0.0 { 0.1 } else { 0.05 };
    let y = 2.87 * x - 3.0 * x * x - 0.275_095_07 + t2 * 0.05;
    let (cx, cy, cz) = (x / y, 1.0, (1.0 - x - y) / y);
    let lms = [
        0.7328 * cx + 0.4296 * cy - 0.1624 * cz,
        -0.7036 * cx + 1.6975 * cy + 0.0061 * cz,
        0.0030 * cx + 0.0136 * cy + 0.9834 * cz,
    ];
    let d65 = [0.949_237, 1.03542, 1.08728];
    let scale: [f32; 3] = std::array::from_fn(|i| d65[i] / lms[i]);
    std::array::from_fn(|r| {
        std::array::from_fn(|c| (0..3).map(|k| FROM_LMS[r][k] * scale[k] * TO_LMS[k][c]).sum())
    })
}

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct LightInstance {
    pos: [f32; 2],
    radius: f32,
    height: f32,
    /// Linear, times its intensity; the layers it reaches in the last.
    color: [f32; 4],
}

/// A light instance's bytes, for tests that draw lights without a window.
#[cfg(test)]
pub(crate) fn light_instance_bytes(
    pos: [f32; 2],
    radius: f32,
    height: f32,
    color: [f32; 4],
) -> Vec<u8> {
    bytemuck::bytes_of(&LightInstance { pos, radius, height, color }).to_vec()
}

/// Mirrors `Post` in the WGSL; every field a vec4 so the layouts agree.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct PostUniform {
    /// Centre (uv), strength, decay.
    shaft: [f32; 4],
    /// Colour, reach (in uv, along x).
    shaft_color: [f32; 4],
    /// Strength, threshold, knee, exposure.
    bloom: [f32; 4],
    /// Saturation, contrast, vignette, grain.
    grade: [f32; 4],
    lift: [f32; 4],
    gain: [f32; 4],
    /// Time in seconds, whether the world is upscaled, then unused.
    time: [f32; 4],
    /// Chromatic aberration, tonemapping (0 soft, 1 none, 2 neutral, 3
    /// ACES), white balance on, lens distortion on.
    effects: [f32; 4],
    /// Lens distortion: intensity, its angle and spread, 1 / scale.
    distortion: [f32; 4],
    /// White balance's matrix, by rows.
    balance: [[f32; 4]; 3],
    bloom_tint: [f32; 4],
    /// Camera roll: cos, sin, 1 / the zoom that hides the corners, the
    /// view's aspect (all zero when level).
    roll: [f32; 4],
    /// Anamorphic streak strength, lens dirt strength, light wrap, unused.
    lens: [f32; 4],
    /// The streaks' colour.
    streak_tint: [f32; 4],
    /// Glow over figures: [`FigureGlow`]'s fields, then whether it's in use.
    figure: [f32; 4],
}

struct Mip {
    view: wgpu::TextureView,
    /// Reads this level, for the next pass down or up.
    read: wgpu::BindGroup,
}

/// Targets sized to the window, rebuilt when the scale changes.
struct Targets {
    light: wgpu::TextureView,
    /// Lets the light pass read the material target.
    material: wgpu::BindGroup,
    mips: Vec<Mip>,
    shafts: wgpu::TextureView,
    prefilter: wgpu::BindGroup,
    shafts_read: wgpu::BindGroup,
    composite: wgpu::BindGroup,
}

pub(crate) struct Post {
    light_pipeline: wgpu::RenderPipeline,
    prefilter_pipeline: wgpu::RenderPipeline,
    down_pipeline: wgpu::RenderPipeline,
    up_pipeline: wgpu::RenderPipeline,
    shafts_pipeline: wgpu::RenderPipeline,
    composite_pipeline: wgpu::RenderPipeline,
    tex_layout: wgpu::BindGroupLayout,
    prefilter_layout: wgpu::BindGroupLayout,
    shafts_layout: wgpu::BindGroupLayout,
    composite_layout: wgpu::BindGroupLayout,
    linear: wgpu::Sampler,
    uniform: wgpu::Buffer,
    light_buffer: wgpu::Buffer,
    light_capacity: usize,
    lights: Vec<LightInstance>,
    pub light_layers: LightLayers,
    /// How much of the glow lands on figures: see
    /// [`crate::Renderer::set_figure_glow`].
    pub figure_glow: FigureGlow,
    pub lighting: Lighting,
    pub effects: CameraEffects,
    targets: Targets,
    started: std::time::Instant,
}

impl Post {
    /// `tex_layout` is one texture and a filtering sampler; `world` the HDR
    /// world target, `size` its size in pixels.
    pub fn new(
        device: &wgpu::Device,
        tex_layout: &wgpu::BindGroupLayout,
        nearest: &wgpu::Sampler,
        surface_format: wgpu::TextureFormat,
        world: &wgpu::TextureView,
        material: &wgpu::TextureView,
        size: (u32, u32),
    ) -> Self {
        let linear = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("linear sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("post uniform"),
            size: std::mem::size_of::<PostUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let prefilter_layout = layout(device, "prefilter bindings", &[Tex, Tex, Samp, Uniform]);
        let shafts_layout = layout(device, "shafts bindings", &[Tex, Samp, Uniform]);
        let composite_layout =
            layout(device, "composite bindings", &[Tex, Tex, Tex, Tex, Samp, Samp, Uniform, Tex]);

        let light_pipeline = light_pipeline(device, tex_layout);
        let fullscreen = |label: &str,
                          fragment: &str,
                          layout: &wgpu::BindGroupLayout,
                          format: wgpu::TextureFormat,
                          blend: Option<wgpu::BlendState>| {
            fullscreen_pipeline(device, label, fragment, layout, format, blend)
        };
        let prefilter_pipeline =
            fullscreen("prefilter", shaders::PREFILTER, &prefilter_layout, HDR_FORMAT, None);
        let down_pipeline = fullscreen("bloom down", shaders::DOWN, tex_layout, HDR_FORMAT, None);
        let up_pipeline = fullscreen(
            "bloom up",
            shaders::UP,
            tex_layout,
            HDR_FORMAT,
            Some(wgpu::BlendState::ADDITIVE),
        );
        let shafts_pipeline =
            fullscreen("shafts", shaders::SHAFTS, &shafts_layout, HDR_FORMAT, None);
        let composite_pipeline =
            fullscreen("composite", shaders::COMPOSITE, &composite_layout, surface_format, None);
        let light_buffer =
            crate::create_instance_buffer::<LightInstance>(device, INITIAL_LIGHT_CAPACITY);

        let targets = Targets::new(
            device,
            tex_layout,
            &prefilter_layout,
            &shafts_layout,
            &composite_layout,
            &linear,
            nearest,
            &uniform,
            world,
            material,
            size,
        );
        Post {
            light_pipeline,
            prefilter_pipeline,
            down_pipeline,
            up_pipeline,
            shafts_pipeline,
            composite_pipeline,
            tex_layout: tex_layout.clone(),
            prefilter_layout,
            shafts_layout,
            composite_layout,
            linear,
            uniform,
            light_buffer,
            light_capacity: INITIAL_LIGHT_CAPACITY,
            lights: Vec::new(),
            light_layers: LightLayers::ALL,
            figure_glow: FigureGlow::ALL,
            lighting: Lighting::default(),
            effects: CameraEffects::default(),
            targets,
            started: std::time::Instant::now(),
        }
    }

    /// Rebuilds the targets for a new world target.
    pub fn resize(
        &mut self,
        device: &wgpu::Device,
        nearest: &wgpu::Sampler,
        world: &wgpu::TextureView,
        material: &wgpu::TextureView,
        size: (u32, u32),
    ) {
        self.targets = Targets::new(
            device,
            &self.tex_layout,
            &self.prefilter_layout,
            &self.shafts_layout,
            &self.composite_layout,
            &self.linear,
            nearest,
            &self.uniform,
            world,
            material,
            size,
        );
    }

    pub fn clear_lights(&mut self) {
        self.lights.clear();
    }

    pub fn push_light(&mut self, light: Light, offset: [f32; 2]) {
        let [r, g, b, _] = light.color.to_linear();
        let i = light.intensity;
        self.lights.push(LightInstance {
            pos: [light.x + offset[0], light.y + offset[1]],
            radius: light.radius,
            height: light.height,
            color: [r * i, g * i, b * i, self.light_layers.bits()],
        });
    }

    /// Lights the world target and composites it into `frame`, inside the
    /// window's `viewport`.
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        frame: &wgpu::TextureView,
        viewport: (u32, u32, u32, u32),
        world: (u32, u32),
    ) {
        let l = self.lighting;
        let upscale = if viewport.2 > world.0 { 1.0 } else { 0.0 };
        let shafts = l.shafts.unwrap_or(Shafts {
            x: 0.0,
            y: 0.0,
            color: Color::BLACK,
            strength: 0.0,
            decay: 0.9,
            reach: 1.0,
        });
        let rgb = |c: Color| {
            let [r, g, b, _] = c.to_linear();
            [r, g, b, 0.0]
        };
        let [sr, sg, sb, _] = shafts.color.to_linear();
        let mut uniform = PostUniform {
            shaft: [
                shafts.x / VIEW_WIDTH as f32,
                shafts.y / VIEW_HEIGHT as f32,
                shafts.strength,
                shafts.decay,
            ],
            shaft_color: [sr, sg, sb, shafts.reach / VIEW_WIDTH as f32],
            bloom: [l.bloom, l.bloom_threshold, l.bloom_threshold * 0.5, l.exposure],
            grade: [l.saturation, l.contrast, l.vignette, l.grain],
            lift: rgb(l.lift),
            gain: rgb(l.gain),
            time: [self.started.elapsed().as_secs_f32() % 1000.0, upscale, 0.0, 0.0],
            ..effects_uniform(&self.effects)
        };
        let glow = self.figure_glow;
        uniform.figure = [
            glow.behind.max(0.0),
            glow.side.max(0.0),
            glow.reach.max(1.0),
            f32::from(glow.behind != 1.0 || glow.side != 1.0),
        ];
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
        if self.lights.len() > self.light_capacity {
            self.light_capacity = self.lights.len().next_power_of_two();
            self.light_buffer =
                crate::create_instance_buffer::<LightInstance>(device, self.light_capacity);
        }
        queue.write_buffer(&self.light_buffer, 0, bytemuck::cast_slice(&self.lights));

        let t = &self.targets;
        {
            // Already linear: `begin_pass` would convert it a second time.
            let ambient = ambient_linear(&l);
            let mut pass = crate::begin_pass_linear(encoder, &t.light, Some(ambient), "light pass");
            if !self.lights.is_empty() {
                pass.set_pipeline(&self.light_pipeline);
                pass.set_bind_group(0, &t.material, &[]);
                pass.set_vertex_buffer(0, self.light_buffer.slice(..));
                pass.draw(0..6, 0..self.lights.len() as u32);
            }
        }
        let fullscreen = |encoder: &mut wgpu::CommandEncoder,
                          target: &wgpu::TextureView,
                          clear: bool,
                          pipeline: &wgpu::RenderPipeline,
                          bind: &wgpu::BindGroup,
                          label: &str| {
            let load = clear.then_some(Color::BLACK);
            let mut pass = crate::begin_pass(encoder, target, load, label);
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, bind, &[]);
            pass.draw(0..3, 0..1);
        };
        fullscreen(
            encoder,
            &t.mips[0].view,
            true,
            &self.prefilter_pipeline,
            &t.prefilter,
            "prefilter",
        );
        for i in 1..t.mips.len() {
            let (src, dst) = (&t.mips[i - 1], &t.mips[i]);
            fullscreen(encoder, &dst.view, true, &self.down_pipeline, &src.read, "bloom down");
        }
        // Rays come from the bright pass before the upsample blurs it.
        fullscreen(encoder, &t.shafts, true, &self.shafts_pipeline, &t.shafts_read, "shafts");
        for i in (1..t.mips.len()).rev() {
            let (dst, src) = (&t.mips[i - 1], &t.mips[i]);
            fullscreen(encoder, &dst.view, false, &self.up_pipeline, &src.read, "bloom up");
        }
        {
            let mut pass = crate::begin_pass(encoder, frame, Some(Color::BLACK), "composite");
            let (x, y, w, h) = viewport;
            pass.set_viewport(x as f32, y as f32, w as f32, h as f32, 0.0, 1.0);
            pass.set_pipeline(&self.composite_pipeline);
            pass.set_bind_group(0, &t.composite, &[]);
            pass.draw(0..3, 0..1);
        }
        self.lights.clear();
    }
}

/// The camera effects' part of the post uniform (the rest zero).
fn effects_uniform(e: &CameraEffects) -> PostUniform {
    let balance = e.white_balance;
    let balanced = balance.temperature != 0.0 || balance.tint != 0.0;
    let m = white_balance_matrix(balance);
    let row = |r: [f32; 3]| [r[0], r[1], r[2], 0.0];
    let d = e.lens_distortion;
    let distorted = d.intensity != 0.0;
    // URP's: the stronger, the wider the angle of the lens it imitates.
    let amount = 1.6 * (d.intensity * 100.0).abs().max(1.0);
    let theta = amount.min(160.0).to_radians();
    let sigma = 2.0 * (theta * 0.5).tan();
    let [tr, tg, tb, _] = e.bloom_tint.to_linear();
    let tonemap = match e.tonemapping {
        Tonemapping::Soft => 0.0,
        Tonemapping::None => 1.0,
        Tonemapping::Neutral => 2.0,
        Tonemapping::Aces => 3.0,
    };
    let flag = |on: bool| if on { 1.0 } else { 0.0 };
    PostUniform {
        effects: [e.chromatic_aberration.clamp(0.0, 1.0), tonemap, flag(balanced), flag(distorted)],
        distortion: [d.intensity.clamp(-1.0, 1.0), theta, sigma, 1.0 / d.scale.max(0.01)],
        balance: [row(m[0]), row(m[1]), row(m[2])],
        bloom_tint: [tr, tg, tb, 0.0],
        roll: roll_uniform(e.roll),
        lens: [e.anamorphic.max(0.0), e.lens_dirt.max(0.0), e.light_wrap.max(0.0), 0.0],
        streak_tint: {
            let [r, g, b, _] = e.anamorphic_tint.to_linear();
            [r, g, b, 0.0]
        },
        ..bytemuck::Zeroable::zeroed()
    }
}

/// The roll part of the post uniform for `degrees`: zero when level.
fn roll_uniform(degrees: f32) -> [f32; 4] {
    if degrees == 0.0 || !degrees.is_finite() {
        return [0.0; 4];
    }
    let (sin, cos) = degrees.to_radians().sin_cos();
    let aspect = crate::VIEW_WIDTH as f32 / crate::VIEW_HEIGHT as f32;
    // The view turned by the roll fits inside the frame once scaled by this.
    let cover = cos.abs() + aspect * sin.abs();
    [cos, sin, 1.0 / cover, aspect]
}

/// What the light map is cleared to: the ambient colour in linear light,
/// times its intensity. Its alpha gathers rim lights' glow (see
/// [`CameraEffects::light_wrap`]), so it starts at none.
fn ambient_linear(l: &Lighting) -> [f32; 4] {
    let [r, g, b, _] = l.ambient.to_linear();
    let k = l.ambient_intensity;
    [r * k, g * k, b * k, 0.0]
}

impl Targets {
    #[allow(clippy::too_many_arguments)]
    fn new(
        device: &wgpu::Device,
        tex_layout: &wgpu::BindGroupLayout,
        prefilter_layout: &wgpu::BindGroupLayout,
        shafts_layout: &wgpu::BindGroupLayout,
        composite_layout: &wgpu::BindGroupLayout,
        linear: &wgpu::Sampler,
        nearest: &wgpu::Sampler,
        uniform: &wgpu::Buffer,
        world: &wgpu::TextureView,
        material: &wgpu::TextureView,
        size: (u32, u32),
    ) -> Self {
        // As big as the world, so a light shades each pixel of a normal map.
        let light = hdr_target(device, "light map", size);
        let material_read = crate::bind_texture(device, tex_layout, material, nearest);
        let mut mips = Vec::new();
        let (mut w, mut h) = (size.0 / 2, size.1 / 2);
        while mips.len() < BLOOM_LEVELS && w >= 8 && h >= 8 {
            let view = hdr_target(device, "bloom level", (w, h));
            let read = crate::bind_texture(device, tex_layout, &view, linear);
            mips.push(Mip { view, read });
            (w, h) = (w / 2, h / 2);
        }
        // Rays are soft; a quarter of the target is plenty.
        let ray_size = (size.0 / 4).max(1);
        let shafts = hdr_target(device, "shafts", (ray_size, (size.1 / 4).max(1)));
        let bright = &mips[1.min(mips.len() - 1)].view;
        let prefilter = bind(
            device,
            prefilter_layout,
            &[Res::Tex(world), Res::Tex(&light), Res::Samp(linear), Res::Buf(uniform)],
        );
        let shafts_read =
            bind(device, shafts_layout, &[Res::Tex(bright), Res::Samp(linear), Res::Buf(uniform)]);
        let composite = bind(
            device,
            composite_layout,
            &[
                Res::Tex(world),
                Res::Tex(&light),
                Res::Tex(&mips[0].view),
                Res::Tex(&shafts),
                Res::Samp(linear),
                Res::Samp(nearest),
                Res::Buf(uniform),
                Res::Tex(material),
            ],
        );
        Targets { light, material: material_read, mips, shafts, prefilter, shafts_read, composite }
    }
}

pub(crate) fn hdr_target(
    device: &wgpu::Device,
    label: &str,
    size: (u32, u32),
) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: HDR_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

/// An HDR target as a texture that can be read back, for tests.
#[cfg(test)]
pub(crate) fn hdr_target_texture(device: &wgpu::Device, size: (u32, u32)) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("test target"),
        size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: HDR_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

#[derive(Clone, Copy)]
enum Slot {
    Tex,
    Samp,
    Uniform,
}
use Slot::{Samp, Tex, Uniform};

fn layout(device: &wgpu::Device, label: &str, slots: &[Slot]) -> wgpu::BindGroupLayout {
    let entries: Vec<_> = slots
        .iter()
        .enumerate()
        .map(|(i, slot)| wgpu::BindGroupLayoutEntry {
            binding: i as u32,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: match slot {
                Tex => wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                Samp => wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                Uniform => wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
            },
            count: None,
        })
        .collect();
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(label),
        entries: &entries,
    })
}

enum Res<'a> {
    Tex(&'a wgpu::TextureView),
    Samp(&'a wgpu::Sampler),
    Buf(&'a wgpu::Buffer),
}

fn bind(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, res: &[Res]) -> wgpu::BindGroup {
    let entries: Vec<_> = res
        .iter()
        .enumerate()
        .map(|(i, r)| wgpu::BindGroupEntry {
            binding: i as u32,
            resource: match r {
                Res::Tex(v) => wgpu::BindingResource::TextureView(v),
                Res::Samp(s) => wgpu::BindingResource::Sampler(s),
                Res::Buf(b) => b.as_entire_binding(),
            },
        })
        .collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("post bind group"),
        layout,
        entries: &entries,
    })
}

fn fullscreen_pipeline(
    device: &wgpu::Device,
    label: &str,
    fragment: &str,
    bind_layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
) -> wgpu::RenderPipeline {
    let source = format!("{}\n{}\n{}", shaders::FULLSCREEN, shaders::POST_UNIFORM, fragment);
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: &[Some(bind_layout)],
        ..Default::default()
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&layout),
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
                blend,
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

/// The light pass's pipeline; `tex_layout` is how it reads the material target.
pub(crate) fn light_pipeline(
    device: &wgpu::Device,
    tex_layout: &wgpu::BindGroupLayout,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("light shader"),
        source: wgpu::ShaderSource::Wgsl(shaders::LIGHT.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("light layout"),
        bind_group_layouts: &[Some(tex_layout)],
        ..Default::default()
    });
    const ATTRS: [wgpu::VertexAttribute; 4] = wgpu::vertex_attr_array![
        0 => Float32x2, 1 => Float32, 2 => Float32, 3 => Float32x4
    ];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("light pipeline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<LightInstance>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &ATTRS,
            })],
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: HDR_FORMAT,
                blend: Some(wgpu::BlendState::ADDITIVE),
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
    /// The roll shader's maths: where a screen uv samples the frame.
    fn rolled(r: [f32; 4], uv: [f32; 2]) -> [f32; 2] {
        let p = [(uv[0] - 0.5) * r[3] * r[2], (uv[1] - 0.5) * r[2]];
        let q = [p[0] * r[0] - p[1] * r[1], p[0] * r[1] + p[1] * r[0]];
        [q[0] / r[3] + 0.5, q[1] + 0.5]
    }

    #[test]
    fn a_rolled_camera_never_samples_past_the_frame() {
        assert_eq!(super::roll_uniform(0.0), [0.0; 4]);
        for degrees in [-12.0, -4.0, 0.5, 3.0, 8.0, 15.0f32] {
            let r = super::roll_uniform(degrees);
            let mut widest = 0.0f32;
            for corner in [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]] {
                let [u, v] = rolled(r, corner);
                assert!((-1e-4..=1.0 + 1e-4).contains(&u), "{degrees}: u {u}");
                assert!((-1e-4..=1.0 + 1e-4).contains(&v), "{degrees}: v {v}");
                widest = widest.max(u.min(1.0 - u).abs().min(v.min(1.0 - v).abs()));
            }
            // Tight: some corner touches an edge, so it zooms no more than it must.
            let touches = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]].iter().any(|&c| {
                let [u, v] = rolled(r, c);
                u.abs() < 1e-3 || (1.0 - u).abs() < 1e-3 || v.abs() < 1e-3 || (1.0 - v).abs() < 1e-3
            });
            assert!(touches, "{degrees}: zoomed further than needed ({widest})");
        }
    }

    use super::*;

    fn apply(m: [[f32; 3]; 3], c: [f32; 3]) -> [f32; 3] {
        std::array::from_fn(|r| (0..3).map(|k| m[r][k] * c[k]).sum())
    }

    #[test]
    fn white_balance_at_zero_changes_nothing() {
        let m = white_balance_matrix(WhiteBalance::default());
        for (r, row) in m.iter().enumerate() {
            for (c, v) in row.iter().enumerate() {
                let want = if r == c { 1.0 } else { 0.0 };
                assert!((v - want).abs() < 0.01, "{m:?}");
            }
        }
    }

    #[test]
    fn warmer_is_yellower_and_tint_is_magenta() {
        let grey = [0.5, 0.5, 0.5];
        let warm = apply(white_balance_matrix(WhiteBalance { temperature: 50.0, tint: 0.0 }), grey);
        let cool =
            apply(white_balance_matrix(WhiteBalance { temperature: -50.0, tint: 0.0 }), grey);
        assert!(warm[0] > warm[2] + 0.05, "warm: {warm:?}");
        assert!(cool[2] > cool[0] + 0.05, "cool: {cool:?}");
        let magenta =
            apply(white_balance_matrix(WhiteBalance { temperature: 0.0, tint: 50.0 }), grey);
        assert!(magenta[1] < magenta[0] && magenta[1] < magenta[2], "{magenta:?}");
    }

    #[test]
    fn effects_off_leave_the_uniform_alone() {
        let u = effects_uniform(&CameraEffects::default());
        assert_eq!(u.effects, [0.0; 4], "no aberration, soft tonemapping, nothing on");
        assert_eq!(u.bloom_tint, [1.0, 1.0, 1.0, 0.0]);
        let on = effects_uniform(&CameraEffects {
            tonemapping: Tonemapping::Aces,
            chromatic_aberration: 2.0,
            white_balance: WhiteBalance { temperature: 10.0, tint: 0.0 },
            lens_distortion: LensDistortion { intensity: 0.5, scale: 2.0 },
            ..CameraEffects::default()
        });
        assert_eq!(on.effects, [1.0, 3.0, 1.0, 1.0], "aberration clamped to 1");
        assert_eq!(on.distortion[3], 0.5);
    }
}

#[cfg(all(test, feature = "hooks"))]
mod rim_tests {
    use crate::*;

    /// A grey 40x40 sprite whose surface faces right, lit by `light` under
    /// a dim ambient, with `wrap` light wrap: the frame's sRGB bytes.
    fn frame(light: Light, wrap: f32) -> Option<Vec<u8>> {
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let mut r = pollster::block_on(Renderer::headless((VIEW_WIDTH, VIEW_HEIGHT), format))
            .map_err(|e| eprintln!("No GPU adapter ({e}): skipping"))
            .ok()?;
        let grey = vec![128u8; 40 * 40 * 4];
        let tex = r.load_texture(&grey, 40, 40);
        let facing_right: Vec<u8> = (0..40 * 40).flat_map(|_| [225u8, 128, 255, 255]).collect();
        r.set_material(tex, &facing_right, 40, 40);
        r.set_lighting(Lighting { ambient_intensity: 0.2, vignette: 0.0, ..Lighting::default() });
        r.set_camera_effects(CameraEffects { light_wrap: wrap, ..CameraEffects::default() });
        r.sprite(tex, [0.0, 0.0, 40.0, 40.0], 300.0, 160.0, 40.0, 40.0, false, Color::WHITE);
        r.light(light);
        r.present(Color::BLACK);
        r.read_offscreen()
    }

    fn red(f: &[u8], x: u32, y: u32) -> u8 {
        f[((y * VIEW_WIDTH + x) * 4) as usize]
    }

    #[test]
    fn a_rim_light_behind_a_mapped_sprite_lights_and_wraps_it() {
        // (A steeply turned surface, as at a sprite's bevelled outline.)
        let rim = Light {
            x: 380.0,
            y: 180.0,
            radius: 200.0,
            color: Color::WHITE,
            intensity: 2.0,
            height: -20.0,
        };
        let (Some(dark), Some(lit), Some(wrapped)) =
            (frame(Light { intensity: 0.0, ..rim }, 0.0), frame(rim, 0.0), frame(rim, 2.0))
        else {
            return;
        };
        let (d, l, w) = (red(&dark, 320, 180), red(&lit, 320, 180), red(&wrapped, 320, 180));
        assert!(l > d + 10, "the rim lights it: {d} -> {l}");
        assert!(w > l + 10, "wrap glows over it: {l} -> {w}");
        // Off the sprite, a rim light lights nothing.
        assert_eq!(red(&lit, 360, 100), red(&dark, 360, 100));
    }
}

#[cfg(all(test, feature = "hooks"))]
mod layer_tests {
    use crate::*;

    /// Two grey squares under a dim ambient, scenery at x 200 and a figure at
    /// x 400 (drawn with `gain`), with or without maps, and one wide light
    /// kept to `layers`: how red the scenery, the figure and the bare ground
    /// between them are.
    fn lit(layers: Option<LightLayers>, maps: bool, gain: [f32; 4]) -> Option<[u8; 3]> {
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let mut r = pollster::block_on(Renderer::headless((VIEW_WIDTH, VIEW_HEIGHT), format))
            .map_err(|e| eprintln!("No GPU adapter ({e}): skipping"))
            .ok()?;
        let tex = r.load_texture(&vec![128u8; 40 * 40 * 4], 40, 40);
        if maps {
            let flat: Vec<u8> = (0..40 * 40).flat_map(|_| [128u8, 128, 255, 255]).collect();
            r.set_material(tex, &flat, 40, 40);
        }
        r.set_lighting(Lighting { ambient_intensity: 0.2, vignette: 0.0, ..Lighting::default() });
        r.rect(0.0, 0.0, 640.0, 360.0, Color::rgb8(128, 128, 128));
        let src = [0.0, 0.0, 40.0, 40.0];
        r.sprite(tex, src, 200.0, 160.0, 40.0, 40.0, false, Color::WHITE);
        r.set_sprite_layer(SpriteLayer::Figures);
        r.set_sprite_gain(gain);
        r.sprite(tex, src, 400.0, 160.0, 40.0, 40.0, false, Color::WHITE);
        if let Some(layers) = layers {
            r.set_light_layers(layers);
            r.light(Light {
                x: 320.0,
                y: 180.0,
                radius: 400.0,
                color: Color::WHITE,
                intensity: 1.0,
                height: 200.0,
            });
        }
        r.present(Color::BLACK);
        let f = r.read_offscreen()?;
        Some([220, 420, 320].map(|x| f[((180 * VIEW_WIDTH + x) * 4) as usize]))
    }

    #[test]
    fn a_light_kept_to_one_layer_leaves_the_other_dark() {
        for maps in [false, true] {
            let one = [1.0; 4];
            let Some([dark, dark_figure, dark_ground]) = lit(None, maps, one) else { return };
            assert_eq!(dark, dark_figure);
            let [s, f, g] = lit(Some(LightLayers::ALL), maps, one).unwrap();
            assert!(s > dark + 10 && g > dark_ground + 10, "all: {s} {f} {g} from {dark}");
            assert!(s.abs_diff(f) <= 1, "both the same distance away: {s} {f}");
            assert_eq!(lit(Some(LightLayers::SCENERY), maps, one), Some([s, dark, g]));
            assert_eq!(lit(Some(LightLayers::FIGURES), maps, one), Some([dark, f, dark_ground]));
        }
    }

    #[test]
    fn gain_changes_only_the_sprites_it_is_set_for() {
        let Some([scenery, figure, _]) = lit(None, false, [1.0; 4]) else { return };
        let [s, darker, _] = lit(None, false, [0.5, 0.5, 0.5, 1.0]).unwrap();
        let [_, brighter, _] = lit(None, false, [2.0, 2.0, 2.0, 1.0]).unwrap();
        assert_eq!(s, scenery);
        assert!(darker < figure && figure < brighter, "{darker} {figure} {brighter}");
    }

    /// A dark figure and dark scenery in front of a glowing wall, with
    /// `glow` of it let onto figures: how red each is.
    fn against_a_glow(glow: f32) -> Option<[u8; 2]> {
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let mut r = pollster::block_on(Renderer::headless((VIEW_WIDTH, VIEW_HEIGHT), format))
            .map_err(|e| eprintln!("No GPU adapter ({e}): skipping"))
            .ok()?;
        let tex = r.load_texture(&[20, 20, 20, 255].repeat(40 * 40), 40, 40);
        r.set_lighting(Lighting {
            bloom: 0.8,
            bloom_threshold: 0.5,
            vignette: 0.0,
            ..Lighting::default()
        });
        r.rect(0.0, 0.0, 640.0, 360.0, Color::WHITE);
        let src = [0.0, 0.0, 40.0, 40.0];
        r.sprite(tex, src, 200.0, 160.0, 40.0, 40.0, false, Color::WHITE);
        r.set_sprite_layer(SpriteLayer::Figures);
        r.sprite(tex, src, 400.0, 160.0, 40.0, 40.0, false, Color::WHITE);
        r.set_figure_glow(FigureGlow { behind: glow, side: glow, ..FigureGlow::ALL });
        r.present(Color::BLACK);
        let f = r.read_offscreen()?;
        Some([220, 420].map(|x| f[((180 * VIEW_WIDTH + x) * 4) as usize]))
    }

    #[test]
    fn glow_can_be_kept_off_figures_alone() {
        let Some([scenery, all]) = against_a_glow(1.0) else { return };
        assert!(scenery > 60 && scenery.abs_diff(all) <= 1, "washed alike: {scenery} {all}");
        let [s, half] = against_a_glow(0.5).unwrap();
        let [_, none] = against_a_glow(0.0).unwrap();
        assert_eq!(s, scenery);
        assert!(all > half + 5 && half > none + 5, "{all} {half} {none}");
        assert!(none.abs_diff(20) <= 2, "as drawn: {none}");
    }

    #[test]
    fn glow_from_a_side_fades_across_a_figure() {
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let Ok(mut r) = pollster::block_on(Renderer::headless((VIEW_WIDTH, VIEW_HEIGHT), format))
        else {
            return;
        };
        let tex = r.load_texture(&[20, 20, 20, 255].repeat(40 * 40), 40, 40);
        r.set_lighting(Lighting {
            bloom: 0.8,
            bloom_threshold: 0.5,
            vignette: 0.0,
            ..Lighting::default()
        });
        // The glow is all on his left.
        r.rect(240.0, 130.0, 60.0, 100.0, Color::WHITE);
        r.set_sprite_layer(SpriteLayer::Figures);
        let src = [0.0, 0.0, 40.0, 40.0];
        r.sprite(tex, src, 300.0, 160.0, 40.0, 40.0, false, Color::WHITE);
        r.set_figure_glow(FigureGlow { behind: 0.0, side: 1.0, reach: 12.0 });
        r.present(Color::BLACK);
        let f = r.read_offscreen().unwrap();
        let [edge, inside, far] = [301, 306, 336].map(|x| f[((180 * VIEW_WIDTH + x) * 4) as usize]);
        assert!(edge > inside + 5 && inside > far + 5, "{edge} {inside} {far}");
        assert!(far.abs_diff(20) <= 2, "his far side is as drawn: {far}");
    }

    #[test]
    fn layers_and_gain_last_one_frame() {
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let Ok(mut r) = pollster::block_on(Renderer::headless((VIEW_WIDTH, VIEW_HEIGHT), format))
        else {
            return;
        };
        r.set_sprite_layer(SpriteLayer::Figures);
        r.set_sprite_gain([0.0; 4]);
        r.set_light_layers(LightLayers::FIGURES);
        r.set_figure_glow(FigureGlow { behind: 0.0, ..FigureGlow::ALL });
        r.present(Color::BLACK);
        assert_eq!(r.sprite_layer, SpriteLayer::Scenery);
        assert_eq!(r.sprite_gain, [1.0; 4]);
        assert_eq!(r.post.light_layers, LightLayers::ALL);
        assert_eq!(r.post.figure_glow, FigureGlow::ALL);
    }
}
