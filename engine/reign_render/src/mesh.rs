//! 3D meshes drawn into the 2D world, shaded like Unity URP's Lit and Unlit
//! shaders.
//!
//! A mesh is uploaded once ([`crate::Renderer::load_mesh`]) and then drawn
//! any number of times a frame with a transform, a [`MeshMaterial`] and a
//! tint ([`crate::Renderer::draw_mesh`]), seen through the current
//! [`Camera3D`] and lit by the [`Sun`] and up to [`MAX_LIGHTS_3D`]
//! [`PointLight3D`]s, through clusters of the main camera's view (Forward+)
//! or, for other views, each draw's nearest [`LIGHTS_PER_OBJECT`].
//!
//! Meshes land in the HDR world in draw order, like sprites, so 2D and 3D
//! layer by when they were queued: a 3D background behind the sprites, or a
//! 3D prop in front of them. Meshes queued one after another form a *run*
//! that shares one depth buffer, so they hide each other properly; anything
//! 2D queued between two meshes, or [`crate::Renderer::new_mesh_run`], ends
//! the run, and the next run is drawn over it. In a run the opaque meshes
//! are drawn first, then the transparent ones from back to front. Being in
//! the world, meshes are fogged, lit by 2D lights, bloomed and graded like
//! everything else.
//!
//! [`Camera3D`]: crate::Camera3D

use crate::math3d::{Mat4, Vec3};
use crate::{Color, TextureId};

/// One corner of a mesh: where it is, which way the surface faces there,
/// where it samples textures (0..1, v down) and its colour (sRGB,
/// multiplied by the material and the draw's tint).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vertex3D {
    pub position: Vec3,
    pub normal: Vec3,
    pub uv: [f32; 2],
    pub color: Color,
}

impl Vertex3D {
    pub fn new(position: Vec3, normal: Vec3, uv: [f32; 2]) -> Self {
        Vertex3D { position, normal, uv, color: Color::WHITE }
    }
}

/// Triangles to upload with [`crate::Renderer::load_mesh`]. Each three
/// `indices` are a triangle, counter-clockwise seen from its front: backs
/// aren't drawn unless the material is double-sided.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeshData {
    pub vertices: Vec<Vertex3D>,
    pub indices: Vec<u32>,
    /// Parts of `indices` that take a material each
    /// ([`crate::Renderer::draw_submesh`]). Empty: the whole mesh is one.
    pub submeshes: Vec<std::ops::Range<u32>>,
    /// For a skinned mesh, each vertex's four joints and their weights
    /// (summing to 1): [`crate::Renderer::draw_skinned`] moves it by the
    /// weighted joint matrices. Empty for a rigid mesh.
    pub skin: Vec<([u16; 4], [f32; 4])>,
}

/// The most joint matrices all skinned draws in a frame can use together;
/// past it, a skinned draw shows in its bind pose.
pub const MAX_JOINT_MATRICES: usize = 4096;

/// The [`LIGHTS_PER_OBJECT`] lights that count most on a sphere at `centre`
/// of `radius`: those whose range reaches it, brightest for their distance
/// first. Indices plus one (0 is none), two 16-bit ones to a `u32`.
fn pick_lights(lights: &[GpuLight], centre: Vec3, radius: f32) -> [u32; 4] {
    let mut best: [(f32, u32); LIGHTS_PER_OBJECT] = [(0.0, 0); LIGHTS_PER_OBJECT];
    for (i, l) in lights.iter().enumerate() {
        let p = Vec3::new(l.position[0], l.position[1], l.position[2]);
        let gap = (p - centre).length() - radius;
        if gap > l.position[3] {
            continue;
        }
        let brightness = l.color[0] + l.color[1] + l.color[2];
        let score = brightness / gap.max(0.25).powi(2);
        if score <= best[LIGHTS_PER_OBJECT - 1].0 {
            continue;
        }
        // In score order, the weakest falling off the end.
        let mut at = LIGHTS_PER_OBJECT - 1;
        while at > 0 && best[at - 1].0 < score {
            best[at] = best[at - 1];
            at -= 1;
        }
        best[at] = (score, i as u32 + 1);
    }
    let mut packed = [0u32; 4];
    for (k, &(_, index)) in best.iter().enumerate() {
        packed[k / 2] |= (index & 0xFFFF) << (16 * (k % 2));
    }
    packed
}

/// Milliseconds since the first frame, for swaying in the wind. Drawing
/// only: the game never sees it.
fn wind_clock() -> u32 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u32
}

impl MeshData {
    /// A tuft of grass `height` tall standing on its origin: three tapered
    /// blades crossed like a star, each with a front and a back so it shows
    /// from every side. Normals lean up, so it shades softly like a lawn,
    /// and corners are darker at the root.
    pub fn grass(height: f32) -> MeshData {
        let mut mesh = MeshData::default();
        let up = Vec3::Y;
        for blade in 0..3 {
            let angle = blade as f32 * std::f32::consts::PI / 3.0;
            let across = Vec3::new(angle.cos(), 0.0, angle.sin());
            let face = Vec3::new(-angle.sin(), 0.0, angle.cos());
            let (bottom, top) = (0.22, 0.04);
            let corners = [
                (across * -bottom, [0.0, 1.0], 0.55),
                (across * bottom, [1.0, 1.0], 0.55),
                (across * top + up * height, [0.6, 0.0], 1.0),
                (across * -top + up * height, [0.4, 0.0], 1.0),
            ];
            for side in [1.0f32, -1.0] {
                let normal = (face * (0.35 * side) + up).normalize();
                let start = mesh.vertices.len() as u32;
                for &(p, uv, shade) in &corners {
                    let mut v = Vertex3D::new(p, normal, uv);
                    v.color = Color { r: shade, g: shade, b: shade, a: 1.0 };
                    mesh.vertices.push(v);
                }
                if side > 0.0 {
                    mesh.indices.extend([start, start + 1, start + 2, start, start + 2, start + 3]);
                } else {
                    mesh.indices.extend([start, start + 2, start + 1, start, start + 3, start + 2]);
                }
            }
        }
        mesh
    }

    /// A lighter copy for a distant level of detail, with about `ratio` (0
    /// to 1) of the triangles: edges collapse cheapest first by quadric
    /// error, texture seams, material parts and open borders hold, and a
    /// flat-shaded model comes back flat-shaded. See `simplify.rs`.
    pub fn simplified(&self, ratio: f32) -> MeshData {
        crate::simplify::simplify(self, ratio)
    }

    /// A cube `size` on a side, centred on the origin, a flat normal and
    /// the whole texture per face.
    pub fn cube(size: f32) -> MeshData {
        let h = size * 0.5;
        let mut mesh = MeshData::default();
        // Each face: its normal and two edges spanning it, chosen so the
        // corners go counter-clockwise seen from outside.
        let faces = [
            (Vec3::X, Vec3::new(0.0, 0.0, -1.0), Vec3::Y),
            (-Vec3::X, Vec3::Z, Vec3::Y),
            (Vec3::Y, Vec3::X, Vec3::new(0.0, 0.0, -1.0)),
            (-Vec3::Y, Vec3::X, Vec3::Z),
            (Vec3::Z, Vec3::X, Vec3::Y),
            (-Vec3::Z, -Vec3::X, Vec3::Y),
        ];
        for (normal, u, v) in faces {
            let centre = normal * h;
            mesh.quad(
                [
                    centre - u * h - v * h,
                    centre + u * h - v * h,
                    centre + u * h + v * h,
                    centre - u * h + v * h,
                ],
                normal,
            );
        }
        mesh
    }

    /// A flat rectangle `width` along x and `depth` along z, facing up (+y),
    /// centred on the origin. A floor.
    pub fn plane(width: f32, depth: f32) -> MeshData {
        let (w, d) = (width * 0.5, depth * 0.5);
        let mut mesh = MeshData::default();
        mesh.quad(
            [
                Vec3::new(-w, 0.0, d),
                Vec3::new(w, 0.0, d),
                Vec3::new(w, 0.0, -d),
                Vec3::new(-w, 0.0, -d),
            ],
            Vec3::Y,
        );
        mesh
    }

    /// A sphere of `radius` centred on the origin, `segments` around and
    /// `rings` from pole to pole, smooth-shaded, the texture wrapped round
    /// it once.
    pub fn sphere(radius: f32, segments: u32, rings: u32) -> MeshData {
        let (segments, rings) = (segments.max(3), rings.max(2));
        let mut mesh = MeshData::default();
        for ring in 0..=rings {
            let polar = std::f32::consts::PI * ring as f32 / rings as f32;
            let (sin_p, cos_p) = polar.sin_cos();
            for seg in 0..=segments {
                let around = std::f32::consts::TAU * seg as f32 / segments as f32;
                let (sin_a, cos_a) = around.sin_cos();
                let normal = Vec3::new(sin_p * cos_a, cos_p, -sin_p * sin_a);
                let uv = [seg as f32 / segments as f32, ring as f32 / rings as f32];
                mesh.vertices.push(Vertex3D::new(normal * radius, normal, uv));
            }
        }
        let row = segments + 1;
        for ring in 0..rings {
            for seg in 0..segments {
                let a = ring * row + seg;
                let (b, c, d) = (a + row, a + row + 1, a + 1);
                // Skip the triangles that collapse to a point at the poles.
                if ring != 0 {
                    mesh.indices.extend([a, b, d]);
                }
                if ring != rings - 1 {
                    mesh.indices.extend([d, b, c]);
                }
            }
        }
        mesh
    }

    /// Paints every vertex `color`.
    pub fn with_color(mut self, color: Color) -> MeshData {
        for v in &mut self.vertices {
            v.color = color;
        }
        self
    }

    /// Adds a flat quad, corners counter-clockwise seen from the front
    /// starting bottom-left, with the whole texture on it.
    pub fn quad(&mut self, corners: [Vec3; 4], normal: Vec3) {
        let base = self.vertices.len() as u32;
        let uvs = [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]];
        for (position, uv) in corners.into_iter().zip(uvs) {
            self.vertices.push(Vertex3D::new(position, normal, uv));
        }
        self.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    /// Per-vertex tangents (the way u grows along the surface) with the
    /// handedness in w, for normal maps.
    fn tangents(&self) -> Vec<[f32; 4]> {
        let n = self.vertices.len();
        let (mut tan, mut bitan) = (vec![Vec3::ZERO; n], vec![Vec3::ZERO; n]);
        for tri in self.indices.as_chunks::<3>().0 {
            let [a, b, c] = tri.map(|i| i as usize);
            if a >= n || b >= n || c >= n {
                continue;
            }
            let (va, vb, vc) = (self.vertices[a], self.vertices[b], self.vertices[c]);
            let (e1, e2) = (vb.position - va.position, vc.position - va.position);
            let (du1, dv1) = (vb.uv[0] - va.uv[0], vb.uv[1] - va.uv[1]);
            let (du2, dv2) = (vc.uv[0] - va.uv[0], vc.uv[1] - va.uv[1]);
            let det = du1 * dv2 - du2 * dv1;
            if det.abs() < 1e-12 {
                continue;
            }
            let r = 1.0 / det;
            let t = (e1 * dv2 - e2 * dv1) * r;
            let bt = (e2 * du1 - e1 * du2) * r;
            for i in [a, b, c] {
                tan[i] = tan[i] + t;
                bitan[i] = bitan[i] + bt;
            }
        }
        self.vertices
            .iter()
            .zip(tan.iter().zip(&bitan))
            .map(|(v, (&t, &bt))| {
                // Gram-Schmidt against the normal; any tangent will do where
                // the UVs give none.
                let n = v.normal.normalize();
                let mut t = (t - n * n.dot(t)).normalize();
                if t.length() < 0.5 {
                    let other = if n.x.abs() < 0.9 { Vec3::X } else { Vec3::Y };
                    t = n.cross(other).cross(n).normalize();
                }
                // `bt` is the way v grows, which is *down* the texture: w
                // says whether that's along n x t or against it.
                let w = if n.cross(t).dot(bt) < 0.0 { 1.0 } else { -1.0 };
                [t.x, t.y, t.z, w]
            })
            .collect()
    }
}

/// A mesh loaded with [`crate::Renderer::load_mesh`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MeshId(pub(crate) usize);

/// A material made with [`crate::Renderer::create_material`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MaterialId(pub(crate) usize);

/// Which shading a [`MeshMaterial`] uses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MeshShader {
    /// Physically based: lit by the sun, 3D lights and ambient, with
    /// metallic and smoothness, like URP's Lit.
    #[default]
    Lit,
    /// Its colour as is, like URP's Unlit.
    Unlit,
}

/// How a mesh's surface looks, like a URP material. Textures are the
/// renderer's: a base map from [`crate::Renderer::load_texture`] (sRGB art),
/// a normal map from [`crate::Renderer::load_data_texture`] (linear data,
/// green up, a flat pixel is (128, 128, 255)).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshMaterial {
    pub shader: MeshShader,
    /// Multiplies the base map. Its alpha is the surface's opacity when
    /// `transparent`, and what `alpha_clip` tests.
    pub base_color: Color,
    pub base_map: Option<TextureId>,
    pub normal_map: Option<TextureId>,
    /// How strongly the normal map bends the surface; 1 is as drawn.
    pub normal_strength: f32,
    /// 0 is a dielectric (plastic, stone, wood), 1 a bare metal.
    pub metallic: f32,
    /// 0 is rough and matte, 1 a mirror-sharp highlight.
    pub smoothness: f32,
    /// Light the surface gives off whatever lights it, times
    /// `emission_intensity`; above 1 it blooms.
    pub emission: Color,
    pub emission_intensity: f32,
    /// Pixels whose alpha is below this aren't drawn: cut-outs such as
    /// leaves. 0 turns it off.
    pub alpha_clip: f32,
    /// Texture coordinates are multiplied by `tiling`, then `offset` added.
    pub tiling: [f32; 2],
    pub offset: [f32; 2],
    /// Draws the backs of faces too.
    pub double_sided: bool,
    /// Blends by alpha over what's behind, sorted back to front, without
    /// hiding what's drawn after it.
    pub transparent: bool,
    /// Adds its colour (times its alpha) to what's behind, like light:
    /// fire, sparks, glows. Drawn with the transparent things, back to front.
    pub additive: bool,
    /// Samples textures nearest-texel, for pixel art; otherwise smoothly.
    pub pixelated: bool,
    /// Metallic and smoothness per texel (data, from
    /// [`crate::Renderer::load_data_texture`]), multiplying `metallic` and
    /// `smoothness`, laid out as `metallic_channels` says.
    pub metallic_map: Option<TextureId>,
    pub metallic_channels: MetallicChannels,
    /// Ambient occlusion (data, red channel): how much of the indirect light
    /// (ambient and reflections) reaches each texel.
    pub occlusion_map: Option<TextureId>,
    /// 0 ignores the occlusion map, 1 applies it fully.
    pub occlusion_strength: f32,
    /// Emission per texel (sRGB colour), multiplying `emission`.
    pub emission_map: Option<TextureId>,
}

/// How a [`MeshMaterial::metallic_map`] packs its values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MetallicChannels {
    /// URP's Metallic Map: metallic in red, smoothness in alpha; each
    /// multiplies its slider.
    #[default]
    Urp,
    /// glTF's metallicRoughness texture: metallic in blue, roughness in
    /// green. Metallic is `metallic` x blue; roughness is
    /// `(1 - smoothness)` x green, so smoothness is 1 minus that.
    Gltf,
}

impl Default for MeshMaterial {
    fn default() -> Self {
        MeshMaterial {
            shader: MeshShader::Lit,
            base_color: Color::WHITE,
            base_map: None,
            normal_map: None,
            normal_strength: 1.0,
            metallic: 0.0,
            smoothness: 0.3,
            emission: Color::BLACK,
            emission_intensity: 1.0,
            alpha_clip: 0.0,
            tiling: [1.0, 1.0],
            offset: [0.0, 0.0],
            double_sided: false,
            transparent: false,
            additive: false,
            pixelated: false,
            metallic_map: None,
            metallic_channels: MetallicChannels::Urp,
            occlusion_map: None,
            occlusion_strength: 1.0,
            emission_map: None,
        }
    }
}

/// The directional light and the ambient fill that shade meshes. Set once a
/// frame with [`crate::Renderer::set_sun`]; it applies to every mesh drawn
/// that frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sun {
    /// The way the light travels, from the sun towards the scene.
    pub direction: Vec3,
    pub color: Color,
    /// Multiplies `color`; above 1 lit faces can bloom.
    pub intensity: f32,
    /// What faces turned away from the sun still get.
    pub ambient: Color,
    pub shadows: Shadows,
}

impl Default for Sun {
    fn default() -> Self {
        Sun {
            direction: Vec3::new(-0.4, -1.0, -0.5),
            color: Color::WHITE,
            intensity: 1.0,
            ambient: Color::rgb8(90, 90, 110),
            shadows: Shadows::default(),
        }
    }
}

/// The sun's shadows, like URP's main light shadows: up to
/// [`MAX_CASCADES`] shadow maps [`SHADOW_MAP_SIZE`] texels square, each
/// covering a slice of the 3D camera's view (the last camera set before the
/// frame was drawn) out to `distance`: the near slices small and sharp, the
/// far ones big and soft.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadows {
    pub enabled: bool,
    /// How dark shadows are: 0 none, 1 only ambient light.
    pub strength: f32,
    /// How far ahead of the camera shadows reach, in units. Smaller is
    /// sharper.
    pub distance: f32,
    /// Pushes the shadow map's depths away, in texels, against acne.
    pub depth_bias: f32,
    /// Pushes receiving surfaces out along their normals, in texels.
    pub normal_bias: f32,
    /// How many slices the distance is split into, 1 to [`MAX_CASCADES`].
    pub cascades: u32,
}

impl Default for Shadows {
    fn default() -> Self {
        Shadows {
            enabled: true,
            strength: 1.0,
            distance: 50.0,
            depth_bias: 1.0,
            normal_bias: 1.0,
            cascades: 4,
        }
    }
}

/// The most reflection probes at once.
pub const MAX_PROBES: usize = 4;
/// Each face of a reflection probe's cube, in texels.
pub const PROBE_SIZE: u32 = 128;
const PROBE_LEVELS: u32 = 8;

/// A reflection probe, like URP's: a cube map of everything around
/// `position` (the sky and every opaque mesh, lit), which surfaces inside
/// its box reflect instead of the environment. It's captured the first
/// frame it's set and whenever it changes, or every frame when `realtime`;
/// [`crate::Renderer::refresh_reflection_probes`] captures them again.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReflectionProbe {
    pub position: Vec3,
    /// Half the box's size on each axis, round `position`.
    pub half_extents: Vec3,
    /// Reflects as if from the box's walls rather than from infinitely far
    /// away, so a room's walls show in the right place on its floor.
    pub box_projection: bool,
    /// Multiplies what it reflects.
    pub intensity: f32,
    /// How far inside the box it fades in from the environment, in units.
    pub blend_distance: f32,
    /// Captured again every frame: moving things show, at a cost.
    pub realtime: bool,
}

impl Default for ReflectionProbe {
    fn default() -> Self {
        ReflectionProbe {
            position: Vec3::ZERO,
            half_extents: Vec3::new(5.0, 5.0, 5.0),
            box_projection: false,
            intensity: 1.0,
            blend_distance: 1.0,
            realtime: false,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuProbe {
    /// xyz, intensity.
    centre: [f32; 4],
    /// Half size, 1 for box projection.
    extents: [f32; 4],
    /// Blend distance, mip levels, slot, 1 once captured.
    params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuCapture {
    view_projection: [[f32; 4]; 4],
    inverse: [[f32; 4]; 4],
    eye: [f32; 4],
}

/// The six views of a cube round `position`, (+x, -x, +y, -y, +z, -z), each
/// exactly 90° so they meet edge to edge, with the orientations the shader's
/// `cube_at` expects.
pub(crate) fn cube_views(position: Vec3, near: f32, far: f32) -> [Mat4; 6] {
    let projection = Mat4::perspective(std::f32::consts::FRAC_PI_2, 1.0, near, far);
    [
        (Vec3::X, -Vec3::Y),
        (-Vec3::X, -Vec3::Y),
        (Vec3::Y, Vec3::Z),
        (-Vec3::Y, -Vec3::Z),
        (Vec3::Z, -Vec3::Y),
        (-Vec3::Z, -Vec3::Y),
    ]
    .map(|(axis, up)| projection * Mat4::look_at(position, position + axis, up))
}

/// The most shadow cascades.
pub const MAX_CASCADES: usize = 4;

/// Where light comes from when no light is shining directly: a gradient
/// from the `ground` below through the `horizon` to the `sky` above, like
/// URP's Gradient environment lighting. It replaces the [`Sun`]'s flat
/// ambient, gives smooth and metallic surfaces something to reflect, and is
/// what [`crate::Renderer::sky`] draws.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Environment {
    pub sky: Color,
    pub horizon: Color,
    pub ground: Color,
    /// Multiplies all three colours, for lighting and the drawn sky alike.
    pub intensity: f32,
    /// How strongly surfaces reflect it, 0..1.
    pub reflections: f32,
    /// The sun's disc in the drawn sky: its radius in degrees, 0 for none.
    pub sun_size: f32,
    /// A panorama to use instead of the gradient: an equirectangular image
    /// (twice as wide as it's tall, straight ahead (-z) in the middle, up at
    /// the top), loaded with [`crate::Renderer::load_texture`]. It's drawn
    /// as the sky, reflected (blurrier on rougher surfaces) and, blurred
    /// right down, lights everything, like URP's skybox environment
    /// lighting. `intensity` scales it.
    pub panorama: Option<crate::TextureId>,
    /// Haze that thickens with distance from the camera, like URP's
    /// Environment fog. The sky isn't fogged.
    pub fog: Option<DistanceFog>,
    /// Screen-space ambient occlusion: creases, corners and the ground
    /// round objects darken where nearby meshes shut out the light, like
    /// URP's Screen Space Ambient Occlusion. `None` for none. It's worked
    /// out per run of meshes from the run's depth, after its opaque meshes
    /// and before its transparent ones, and darkens all of their light.
    pub ambient_occlusion: Option<crate::AmbientOcclusion>,
    /// Procedural clouds in the drawn sky (and in reflection probes'
    /// captures), with their shadows on every mesh that receives shadows.
    /// `None` for none.
    pub clouds: Option<Clouds>,
    /// A day-night sky's sun, moon and stars: the sun's disc and glow go
    /// where this says (not where the [`Sun`] light comes from, which is
    /// the moon at night). `None` draws the sun's disc along the light.
    pub celestial: Option<Celestial>,
    /// Fog that lies low and thins with height, like HDRP's Fog: applied
    /// to meshes and the sky along each view ray, with the sun's light
    /// scattered forward through it. `None` for none.
    pub height_fog: Option<HeightFog>,
}

/// Exponential height fog: thickest at and below `height`, thinning by
/// `falloff` a unit above it. Worked out exactly along each view ray (see
/// [`crate::height_fog_optical_depth`]), so it costs no extra pass.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeightFog {
    /// What it looks like away from the sun (linear light is taken from
    /// this sRGB colour).
    pub color: Color,
    /// How thick it is at and below `height`, per unit.
    pub density: f32,
    /// The world y it starts thinning from.
    pub height: f32,
    /// How fast it thins with height: its density falls by e every
    /// `1 / falloff` units up.
    pub falloff: f32,
    /// How much light it scatters forward, -1..1 (Henyey-Greenstein's g):
    /// above 0, a bright glow round the sun when looking towards it.
    pub anisotropy: f32,
}

impl Default for HeightFog {
    fn default() -> Self {
        HeightFog {
            color: Color::rgb8(150, 160, 175),
            density: 0.05,
            height: 0.0,
            falloff: 0.25,
            anisotropy: 0.5,
        }
    }
}

/// A layer of procedural clouds `height` units up. With `volumetric`,
/// clouds with depth fill the layer up to `height + thickness`, raymarched
/// over the sky (see the `clouds` module); without, fractal noise on a
/// flat layer `height` up. They're lit by the [`Sun`] light (bright where
/// it reaches through, darker beneath and where they're thick) and the
/// environment, and shade the ground where they come between it and the
/// sun.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Clouds {
    /// How much of the sky they cover, 0..1.
    pub coverage: f32,
    /// How solid they are, 0..1.
    pub density: f32,
    /// How high the layer is, in world units.
    pub height: f32,
    /// About how wide one cloud is, in units.
    pub scale: f32,
    /// How far they've drifted across the world (x, z), in units.
    pub offset: [f32; 2],
    /// Seconds, which slowly changes their shapes.
    pub time: f32,
    /// Tints them.
    pub color: Color,
    /// How dark their shadows on the ground are, 0..1.
    pub shadows: f32,
    /// How deep the layer is, in units, when volumetric.
    pub thickness: f32,
    /// What kind they are, 0..1: flat stratus sheets at 0, tall heaped
    /// cumulus at 1. Volumetric only.
    pub cloud_type: f32,
    /// Raymarched clouds with depth (with the frame's sky drawn); `false`
    /// for the cheaper flat layer.
    pub volumetric: bool,
}

impl Default for Clouds {
    fn default() -> Self {
        Clouds {
            coverage: 0.5,
            density: 0.9,
            height: 120.0,
            scale: 90.0,
            offset: [0.0, 0.0],
            time: 0.0,
            color: Color::WHITE,
            shadows: 0.6,
            thickness: 80.0,
            cloud_type: 0.7,
            volumetric: true,
        }
    }
}

/// The sky's sun, moon and stars for a time of day.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Celestial {
    /// Towards the sun (normalised): its disc, and the glow round it.
    pub sun: Vec3,
    /// The glow round the sun near the horizon (a sunset), times its
    /// strength.
    pub glow: Color,
    pub glow_strength: f32,
    /// Towards the moon (normalised).
    pub moon: Vec3,
    /// How bright the moon's disc is; 0 hides it.
    pub moon_brightness: f32,
    /// How bright the stars are, 0..1; 0 hides them.
    pub stars: f32,
    /// Seconds, which the stars twinkle by.
    pub time: f32,
}

impl Default for Celestial {
    fn default() -> Self {
        Celestial {
            sun: Vec3::new(0.0, 1.0, 0.0),
            glow: Color::rgb8(255, 150, 80),
            glow_strength: 0.0,
            moon: Vec3::new(0.0, -1.0, 0.0),
            moon_brightness: 0.0,
            stars: 0.0,
            time: 0.0,
        }
    }
}

/// How [`DistanceFog`] thickens with distance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FogMode {
    /// None before `start`, all fog by `end`, evenly between.
    Linear { start: f32, end: f32 },
    /// Thickens quickly then slowly: `density` per unit.
    Exponential { density: f32 },
    /// Clear near the camera, then closing in: `density` per unit.
    ExponentialSquared { density: f32 },
}

/// Distance fog for meshes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DistanceFog {
    pub color: Color,
    pub mode: FogMode,
}

impl Default for DistanceFog {
    fn default() -> Self {
        DistanceFog {
            color: Color::rgb8(150, 160, 175),
            mode: FogMode::ExponentialSquared { density: 0.02 },
        }
    }
}

impl Default for Environment {
    fn default() -> Self {
        Environment {
            sky: Color::rgb8(95, 135, 200),
            horizon: Color::rgb8(190, 200, 215),
            ground: Color::rgb8(70, 62, 55),
            intensity: 1.0,
            reflections: 1.0,
            sun_size: 1.5,
            panorama: None,
            fog: None,
            ambient_occlusion: None,
            clouds: None,
            celestial: None,
            height_fog: None,
        }
    }
}

/// The shadow map's width and height in texels.
pub const SHADOW_MAP_SIZE: u32 = 2048;

/// Which of a swaying model's corners move how much (see [`Sway`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SwayMask {
    /// Worked out from the shape: the higher a corner is above the pivot,
    /// the more it bends, and the farther it is from the trunk's axis, the
    /// more it flutters.
    #[default]
    Auto,
    /// A channel of the vertex colours (0 red, 1 green, 2 blue, 3 alpha)
    /// painted by the artist, 0 still to 1 free, scales the flutter; the
    /// bend still grows with height.
    VertexColor(u8),
    /// The whole model leans as one about its pivot, without flutter
    /// (rocks with moss, signs, lanterns).
    Rigid,
}

/// How a model sways in the wind about a pivot, like the wind on Unity's
/// tree and Unreal's foliage materials: trunks bend more the higher they
/// go, leaves flutter, and each plant keeps its own rhythm. Done in the
/// vertex shader; only drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sway {
    /// Where it bends from, in the world: the base of the trunk. Every part
    /// of one plant (trunk, canopy, LOD) should share it.
    pub pivot: Vec3,
    /// How tall the plant is above `pivot`, in world units: bending is
    /// measured in fractions of it.
    pub height: f32,
    /// How far the trunk bends: 1 is a tree in a breeze.
    pub bend: f32,
    /// How much leaves and branch tips flutter: 1 is a light shiver.
    pub flutter: f32,
    /// 0 to 1: stiffer plants rock more slowly and less far.
    pub stiffness: f32,
    /// 0 to 1, added to a phase from where the pivot is, so neighbours don't
    /// move in step.
    pub phase: f32,
    pub mask: SwayMask,
}

impl Default for Sway {
    fn default() -> Self {
        Sway {
            pivot: Vec3::ZERO,
            height: 1.0,
            bend: 1.0,
            flutter: 1.0,
            stiffness: 0.5,
            phase: 0.0,
            mask: SwayMask::Auto,
        }
    }
}

/// The most swaying instances ([`MeshFlags::sway`]) a frame; the rest are
/// drawn still.
pub const MAX_SWAYS: usize = 65536;

/// One [`Sway`] as the `WIND` shader code's `sways` table holds it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuSway {
    /// Pivot, height.
    pivot: [f32; 4],
    /// Bend, flutter, stiffness, and the mask's code plus the phase (in
    /// its fraction).
    motion: [f32; 4],
}

impl GpuSway {
    fn new(s: &Sway) -> Self {
        let mask = match s.mask {
            SwayMask::Auto => 0.0,
            SwayMask::VertexColor(c) => 1.0 + f32::from(c.min(3)),
            SwayMask::Rigid => 5.0,
        };
        let p = s.pivot;
        GpuSway {
            pivot: [p.x, p.y, p.z, s.height.max(1e-3)],
            motion: [
                s.bend.max(0.0),
                s.flutter.max(0.0),
                s.stiffness.clamp(0.0, 1.0),
                mask + s.phase.rem_euclid(1.0).min(0.999),
            ],
        }
    }
}

/// How one draw takes part in shadows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshFlags {
    /// It throws a shadow from the sun (opaque materials only).
    pub cast_shadows: bool,
    /// Shadows darken it.
    pub receive_shadows: bool,
    /// Sways in the wind, in percent: corners bend more the higher they are
    /// above the mesh's origin (grass, leaves). 0 holds still.
    pub wind: u8,
    /// Parts round the frame's [`Bender`]s, tilting away from each about
    /// its origin (foliage).
    pub bends: bool,
    /// Drawn into shadow maps only, never seen: an object a level of detail
    /// hides for being too small on screen still throws its shadow (and
    /// keeps cached shadow maps valid as the camera moves).
    pub shadow_only: bool,
    /// Sways in the wind about a pivot (trees, bushes, plants from model
    /// packs); takes the place of `wind`. Its shadow sways in the nearest
    /// cascade only, so the farther ones stay cached.
    pub sway: Option<Sway>,
}

impl Default for MeshFlags {
    fn default() -> Self {
        MeshFlags {
            cast_shadows: true,
            receive_shadows: true,
            wind: 0,
            bends: false,
            shadow_only: false,
            sway: None,
        }
    }
}

/// The most wind zones a frame's foliage sways in.
pub const MAX_WIND_ZONES: usize = 8;
/// The most [`Bender`]s a frame's foliage parts round.
pub const MAX_BENDERS: usize = 64;

/// One wind zone, as foliage and particles feel it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindSource {
    /// Blows out from `position` and fades to nothing at `radius`, instead
    /// of along `direction` everywhere.
    pub spherical: bool,
    pub position: Vec3,
    pub radius: f32,
    /// The way it blows (normalised), when not spherical.
    pub direction: Vec3,
    /// Its strength.
    pub main: f32,
    /// How much it swirls, unsteadily.
    pub turbulence: f32,
    /// How much stronger a gust is than `main` (0.5: half as strong again).
    pub pulse_magnitude: f32,
    /// Gusts a second, rolling along with the wind.
    pub pulse_frequency: f32,
}

impl Default for WindSource {
    fn default() -> Self {
        WindSource {
            spherical: false,
            position: Vec3::ZERO,
            radius: 20.0,
            direction: Vec3::new(1.0, 0.0, 0.0),
            main: 1.0,
            turbulence: 0.0,
            pulse_magnitude: 0.0,
            pulse_frequency: 0.0,
        }
    }
}

/// Something foliage parts round: copies whose root is within `radius`
/// (across the ground) tilt away from it, all but flat within half of it
/// with a `strength` of 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bender {
    pub position: Vec3,
    pub radius: f32,
    pub strength: f32,
}

/// A frame's wind and benders. With no zones, foliage sways gently on its
/// own, as it always has.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wind {
    /// The first [`MAX_WIND_ZONES`] count.
    pub zones: Vec<WindSource>,
    /// The first [`MAX_BENDERS`] count: put the ones that matter first.
    pub benders: Vec<Bender>,
    /// Seconds on the wind's clock; `None` keeps the renderer's own (real
    /// time since the first frame).
    pub time: Option<f32>,
}

/// How fast gusts roll along a wind of strength `main`, in units a second.
fn gust_speed(main: f32) -> f32 {
    3.0 + 2.0 * main.abs()
}

/// The gust on top of the main wind `along` units down it at `t` seconds:
/// 0 to `magnitude`. The `MESH` shader's `gust`, which this must match.
pub fn gust(along: f32, t: f32, main: f32, magnitude: f32, frequency: f32) -> f32 {
    if frequency <= 0.0 || magnitude == 0.0 {
        return 0.0;
    }
    let speed = gust_speed(main);
    let p = (along - t * speed) * frequency / speed;
    let tau = std::f32::consts::TAU;
    let s = 0.5 + 0.5 * (p * tau).sin();
    let uneven = 0.5 + 0.5 * (p * tau * 0.37 + 1.7).sin();
    magnitude * s * s * s * (0.55 + 0.45 * uneven)
}

/// Unsteady swirls at `p`, about -1 to 1 on x and z.
fn turbulence(p: Vec3, t: f32) -> Vec3 {
    let x = (t * 2.7 + p.x * 0.9 + p.z * 0.4).sin() + 0.5 * (t * 5.3 + p.z * 1.7).sin();
    let z = (t * 2.3 + p.z * 0.8 - p.x * 0.5).cos() + 0.5 * (t * 4.1 + p.x * 1.3).sin();
    Vec3::new(x / 1.5, 0.0, z / 1.5)
}

impl WindSource {
    /// Its wind at `p`, `t` seconds on: its way times its strength.
    pub fn at(&self, p: Vec3, t: f32) -> Vec3 {
        let direction = self.direction.normalize();
        let (mut way, mut along, mut fade) = (direction, p.dot(direction), 1.0);
        if self.spherical {
            let out = p - self.position;
            let d = out.length();
            fade = (1.0 - d / self.radius.max(1e-4)).clamp(0.0, 1.0);
            way = if d > 1e-4 { out * (1.0 / d) } else { Vec3::ZERO };
            along = d;
        }
        let g = gust(along, t, self.main, self.pulse_magnitude, self.pulse_frequency);
        (way * (self.main * (1.0 + g)) + turbulence(p, t) * self.turbulence) * fade
    }
}

impl Wind {
    /// The wind at `p`, `t` seconds on, from every zone the shader sees:
    /// what foliage leans along. The `MESH` shader's `wind_at`.
    pub fn at(&self, p: Vec3, t: f32) -> Vec3 {
        self.zones.iter().take(MAX_WIND_ZONES).fold(Vec3::ZERO, |sum, z| sum + z.at(p, t))
    }
}

/// Wind seconds: real time since the first frame. Drawing only.
pub fn wind_seconds() -> f32 {
    wind_clock() as f32 * 0.001
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuWindZone {
    /// Centre, radius.
    place: [f32; 4],
    /// Direction, 1 if spherical.
    way: [f32; 4],
    /// Main, turbulence, pulse magnitude, pulse frequency.
    force: [f32; 4],
}

/// What a shadow map's casters are drawn through: its view, and whether
/// plants sway in it (1) or stand still (0).
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct ShadowCasterView {
    view_projection: [[f32; 4]; 4],
    options: [f32; 4],
}

impl ShadowCasterView {
    fn new(view_projection: Mat4, sways: bool) -> Self {
        let sway = if sways { 1.0 } else { 0.0 };
        ShadowCasterView { view_projection: view_projection.cols, options: [sway, 0.0, 0.0, 0.0] }
    }
}

/// The `Wind` uniform of the `WIND` shader code.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct WindUniform {
    /// Zones, benders, seconds, 1 with zones.
    counts: [f32; 4],
    zones: [GpuWindZone; MAX_WIND_ZONES],
    /// Position and radius.
    benders: [[f32; 4]; MAX_BENDERS],
    /// Strengths, four to an element.
    strengths: [[f32; 4]; MAX_BENDERS / 4],
}

impl WindUniform {
    fn new(wind: &Wind) -> Self {
        let zones = &wind.zones[..wind.zones.len().min(MAX_WIND_ZONES)];
        let benders = &wind.benders[..wind.benders.len().min(MAX_BENDERS)];
        let time = wind.time.unwrap_or_else(wind_seconds);
        let mut u = WindUniform {
            counts: [
                zones.len() as f32,
                benders.len() as f32,
                time,
                if zones.is_empty() { 0.0 } else { 1.0 },
            ],
            zones: [GpuWindZone::default(); MAX_WIND_ZONES],
            benders: [[0.0; 4]; MAX_BENDERS],
            strengths: [[0.0; 4]; MAX_BENDERS / 4],
        };
        for (gpu, z) in u.zones.iter_mut().zip(zones) {
            let (p, d) = (z.position, z.direction.normalize());
            *gpu = GpuWindZone {
                place: [p.x, p.y, p.z, z.radius.max(0.0)],
                way: [d.x, d.y, d.z, if z.spherical { 1.0 } else { 0.0 }],
                force: [z.main, z.turbulence, z.pulse_magnitude, z.pulse_frequency.max(0.0)],
            };
        }
        for (n, b) in benders.iter().enumerate() {
            let p = b.position;
            u.benders[n] = [p.x, p.y, p.z, b.radius.max(1e-3)];
            u.strengths[n / 4][n % 4] = b.strength.clamp(0.0, 1.0);
        }
        u
    }
}

/// A cone for a [`PointLight3D`] to shine in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    /// The way the cone points.
    pub direction: Vec3,
    /// Full brightness inside this angle from `direction`, in radians.
    pub inner_angle: f32,
    /// Dark beyond this angle; it fades between the two.
    pub outer_angle: f32,
}

/// A light in 3D space, queued each frame with
/// [`crate::Renderer::light3d`]: it shines in every direction, or in a cone
/// with `spot`, fading to nothing at `range`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointLight3D {
    pub position: Vec3,
    pub color: Color,
    pub intensity: f32,
    pub range: f32,
    pub spot: Option<Spot>,
    /// Meshes throw shadows from it. Lights share
    /// [`LIGHT_SHADOW_MAPS`] shadow maps a frame, first queued first served:
    /// a spot takes one, a point light six (one per face of a cube round
    /// it). A light that doesn't fit casts none.
    pub shadows: bool,
}

/// How many shadow maps 3D lights share a frame: room for, say, four
/// shadowed spots and two shadowed point lights.
pub const LIGHT_SHADOW_MAPS: usize = 16;
/// Each light shadow map's width and height in texels.
pub const LIGHT_SHADOW_SIZE: u32 = 1024;

impl Default for PointLight3D {
    fn default() -> Self {
        PointLight3D {
            position: Vec3::ZERO,
            color: Color::WHITE,
            intensity: 1.0,
            range: 10.0,
            spot: None,
            shadows: false,
        }
    }
}

/// The most 3D cameras a frame can use; more replace the last.
pub const MAX_CAMERAS_3D: usize = 16;
/// The most [`PointLight3D`]s in a frame; more are dropped.
pub const MAX_LIGHTS_3D: usize = 1024;
/// The most point and spot lights that shade any one mesh draw: its
/// nearest and brightest, picked on the CPU as URP does ("per object
/// lights"), so a pixel's cost doesn't grow with the scene's lights.
pub const LIGHTS_PER_OBJECT: usize = 8;
/// Instances a frame that get their own lights; past it, only the sun.
const MAX_LIT_INSTANCES: usize = 65_536;
/// The main camera's view, cut into clusters for lighting (Forward+): this
/// many tiles across and down, and slices of depth, closer ones thinner.
const CLUSTERS_X: usize = 16;
const CLUSTERS_Y: usize = 9;
const CLUSTERS_Z: usize = 32;
const CLUSTERS: usize = CLUSTERS_X * CLUSTERS_Y * CLUSTERS_Z;
/// The most lights one cluster lists; past it, the faintest are left out.
const LIGHTS_PER_CLUSTER: usize = 64;
/// Depth slices run from here to [`CLUSTER_FAR`], spaced evenly in the log
/// of the distance. Must match the `MESH` shader.
const CLUSTER_NEAR: f32 = 0.05;
const CLUSTER_FAR: f32 = 2000.0;

/// Which depth slice a distance in front of the camera falls in.
fn cluster_slice(depth: f32) -> usize {
    let t = (depth.max(CLUSTER_NEAR) / CLUSTER_NEAR).ln() / (CLUSTER_FAR / CLUSTER_NEAR).ln();
    ((t * CLUSTERS_Z as f32) as usize).min(CLUSTERS_Z - 1)
}

/// Lists each cluster's lights, for a camera at `eye` with `view_projection`:
/// a light goes in every cluster its sphere might reach (its screen box and
/// depth range, generously). Returns each cluster's (offset, count) into the
/// one list of indices.
fn build_clusters(
    lights: &[GpuLight],
    view_projection: &Mat4,
    eye: Vec3,
) -> (Vec<[u32; 2]>, Vec<u32>, Vec3) {
    let unproject = |x: f32, y: f32, z: f32| -> Option<Vec3> {
        let inverse = view_projection.inverse()?;
        let [a, b, c, w] = inverse * [x, y, z, 1.0];
        (w.abs() > 1e-9).then(|| Vec3::new(a / w, b / w, c / w))
    };
    let forward = match (unproject(0.0, 0.0, 0.0), unproject(0.0, 0.0, 1.0)) {
        (Some(near), Some(far)) => (far - near).normalize(),
        _ => Vec3::new(0.0, 0.0, -1.0),
    };
    let mut lists: Vec<Vec<u32>> = vec![Vec::new(); CLUSTERS];
    for (i, l) in lights.iter().enumerate() {
        let centre = Vec3::new(l.position[0], l.position[1], l.position[2]);
        let range = l.position[3];
        let depth = (centre - eye).dot(forward);
        if depth + range < CLUSTER_NEAR {
            continue;
        }
        let (z0, z1) = (cluster_slice(depth - range), cluster_slice(depth + range));
        // Its screen box, from its bounding box's corners; the whole view
        // when it surrounds the camera or reaches behind it.
        let mut lo = [1.0f32, 1.0];
        let mut hi = [-1.0f32, -1.0];
        let mut whole = (centre - eye).length() <= range;
        for k in 0..8 {
            let corner = [
                centre.x + if k & 1 == 0 { -range } else { range },
                centre.y + if k & 2 == 0 { -range } else { range },
                centre.z + if k & 4 == 0 { -range } else { range },
                1.0,
            ];
            let [x, y, _, w] = *view_projection * corner;
            if w <= 1e-4 {
                whole = true;
                break;
            }
            lo = [lo[0].min(x / w), lo[1].min(y / w)];
            hi = [hi[0].max(x / w), hi[1].max(y / w)];
        }
        if whole {
            (lo, hi) = ([-1.0, -1.0], [1.0, 1.0]);
        }
        if hi[0] < -1.0 || lo[0] > 1.0 || hi[1] < -1.0 || lo[1] > 1.0 {
            continue;
        }
        let tile =
            |v: f32, n: usize| (((v * 0.5 + 0.5) * n as f32).floor().max(0.0) as usize).min(n - 1);
        let (x0, x1) = (tile(lo[0], CLUSTERS_X), tile(hi[0], CLUSTERS_X));
        // Screen rows count down from the top; clip space's y goes up.
        let (y0, y1) = (tile(-hi[1], CLUSTERS_Y), tile(-lo[1], CLUSTERS_Y));
        for z in z0..=z1 {
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let list = &mut lists[(z * CLUSTERS_Y + y) * CLUSTERS_X + x];
                    if list.len() < LIGHTS_PER_CLUSTER {
                        list.push(i as u32);
                    }
                }
            }
        }
    }
    let mut grid = Vec::with_capacity(CLUSTERS);
    let mut indices = Vec::new();
    for list in lists {
        grid.push([indices.len() as u32, list.len() as u32]);
        indices.extend(list);
    }
    (grid, indices, forward)
}

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct GpuVertex {
    position: [f32; 3],
    normal: [f32; 3],
    uv: [f32; 2],
    tangent: [f32; 4],
    color: [f32; 4],
    joints: [u16; 4],
    weights: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct MeshInstance {
    /// Object to world space.
    model: [[f32; 4]; 4],
    /// Object to world space for normals, as three columns; the first's w
    /// is which camera of the frame sees it, the second's 1 if it casts
    /// shadows, the third's 1 if it receives them.
    normal: [[f32; 4]; 3],
    /// Linear tint.
    color: [f32; 4],
    /// Where its joint matrices start in the frame's joints, or -1 for a
    /// rigid draw; how far wind sways it; whether benders bend it; and its
    /// own index in the frame (which a culled copy keeps, to find its
    /// lights).
    skin: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<MeshInstance>() == 144);

/// The frame's instances, which the GPU culling also reads.
fn create_mesh_instance_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("mesh instances"),
        size: (capacity * std::mem::size_of::<MeshInstance>()) as u64,
        usage: wgpu::BufferUsages::VERTEX
            | wgpu::BufferUsages::COPY_DST
            | wgpu::BufferUsages::STORAGE,
        mapped_at_creation: false,
    })
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuCamera {
    view_projection: [[f32; 4]; 4],
    eye: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuLight {
    /// xyz, and range in w.
    position: [f32; 4],
    /// Linear colour times intensity.
    color: [f32; 4],
    /// The cone's direction (normalised) and 1 for a spot, 0 for a point.
    direction: [f32; 4],
    /// Cosines of the outer and inner angles, its shadow map's number plus
    /// one (0 for none), and how wide a shadow texel is a unit away.
    cone: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct FrameUniform {
    cameras: [GpuCamera; MAX_CAMERAS_3D],
    /// Towards the sun, normalised; w unused.
    to_sun: [f32; 4],
    /// Linear colour times intensity.
    sun_color: [f32; 4],
    ambient: [f32; 4],
    /// How many of `lights` are used, in x.
    counts: [u32; 4],
    /// World to each cascade's clip space.
    shadow_view_projection: [[[f32; 4]; 4]; MAX_CASCADES],
    /// How far ahead of the camera each cascade reaches.
    shadow_splits: [f32; 4],
    /// Each cascade's texel in units, for the biases.
    shadow_texels: [f32; 4],
    /// The camera shadows are fitted to: its eye, and the way it looks.
    shadow_eye: [f32; 4],
    shadow_ahead: [f32; 4],
    /// 1 if shadows are on, strength, one texel in uv, cascade count.
    shadow: [f32; 4],
    /// Normal and depth bias, in texels.
    shadow_bias: [f32; 4],
    /// The environment's colours, linear, times its intensity.
    env_sky: [f32; 4],
    env_horizon: [f32; 4],
    env_ground: [f32; 4],
    /// 1 with an environment, its reflections, the cosine of the sun disc's
    /// radius, 1 with a panorama.
    env: [f32; 4],
    /// The panorama's mip levels and intensity.
    env_panorama: [f32; 4],
    /// Distance fog's linear colour, and its mode in w (0 none, 1 linear,
    /// 2 exponential, 3 exponential squared).
    fog_color: [f32; 4],
    /// Start, end, density.
    fog: [f32; 4],
    /// Clip space back to world space, for the sky's view rays.
    sky_inverse: [[f32; 4]; 4],
    /// Where the sky is seen from.
    sky_eye: [f32; 4],
    /// World to each spot shadow map's clip space.
    spot_shadow_view_projection: [[[f32; 4]; 4]; LIGHT_SHADOW_MAPS],
    probes: [GpuProbe; MAX_PROBES],
    /// The lit target's width and height in pixels, 1 when the main
    /// camera's clusters are listed (0: every draw uses its own lights).
    cluster: [f32; 4],
    /// The main camera's forward direction, which clusters slice along.
    cluster_axis: [f32; 4],
    /// A day-night sky: towards the sun and 1 (0 without one); towards the
    /// moon and its brightness; the sun's glow (linear, times its
    /// strength) and the stars' brightness.
    sky_sun: [f32; 4],
    sky_moon: [f32; 4],
    sky_glow: [f32; 4],
    /// Clouds: coverage, density, height, 1 / scale; drift x, drift z,
    /// shadow strength, seconds; linear tint and 1 with clouds.
    clouds: [f32; 4],
    clouds_move: [f32; 4],
    cloud_color: [f32; 4],
    /// Volumetric clouds: thickness, type, 1 when volumetric, unused.
    clouds_shape: [f32; 4],
    /// Height fog: density at its height, that height, falloff, 1 with it;
    /// its linear colour and anisotropy; how far along the view ray it
    /// starts (volumetric fog draws what's nearer) and how far the sky is.
    height_fog: [f32; 4],
    height_fog_color: [f32; 4],
    height_fog_range: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct MaterialUniform {
    base_color: [f32; 4],
    /// Linear, times intensity.
    emission: [f32; 4],
    /// Metallic, smoothness, alpha clip, 1 for unlit.
    params: [f32; 4],
    /// Tiling, then offset.
    uv: [f32; 4],
    /// Normal strength, 1 with a normal map (else 0), 1 if transparent,
    /// unused.
    normal: [f32; 4],
    /// 1 with a metallic map, 1 for glTF channels, occlusion strength (0
    /// without a map), unused.
    maps: [f32; 4],
}

struct GpuMesh {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    /// Never empty: the whole mesh when it has no parts of its own.
    submeshes: Vec<std::ops::Range<u32>>,
    /// A sphere round every vertex, for culling: centre and radius.
    bounds: (Vec3, f32),
    /// Half the size of the box round every vertex, about the same centre:
    /// tighter than the sphere for long or flat meshes (trees, walls).
    extent: Vec3,
}

/// A sphere round all of `vertices`: the middle of their box, out to the
/// furthest.
fn bounding_sphere(vertices: &[Vertex3D]) -> (Vec3, f32) {
    let (centre, _) = bounding_box(vertices);
    let radius = vertices.iter().map(|v| (v.position - centre).length()).fold(0.0, f32::max);
    (centre, radius)
}

/// The box round all of `vertices`: its centre and half its size.
fn bounding_box(vertices: &[Vertex3D]) -> (Vec3, Vec3) {
    let Some(first) = vertices.first() else { return (Vec3::ZERO, Vec3::ZERO) };
    let (mut lo, mut hi) = (first.position, first.position);
    for v in vertices {
        let p = v.position;
        lo = Vec3::new(lo.x.min(p.x), lo.y.min(p.y), lo.z.min(p.z));
        hi = Vec3::new(hi.x.max(p.x), hi.y.max(p.y), hi.z.max(p.z));
    }
    ((lo + hi) * 0.5, (hi - lo) * 0.5)
}

/// Half the size of the world box round a local box of half-size `extent`
/// placed by `model` (each world axis gathers every local axis's reach).
fn world_extent(model: &Mat4, extent: Vec3) -> Vec3 {
    let [x, y, z] = [Vec3::X, Vec3::Y, Vec3::Z].map(|a| model.transform_vector(a));
    let abs = |v: Vec3| Vec3::new(v.x.abs(), v.y.abs(), v.z.abs());
    abs(x) * extent.x + abs(y) * extent.y + abs(z) * extent.z
}

/// Whether a sphere is at least partly inside what `view_projection` sees:
/// in front of none of the six planes bounding its view.
/// [`sphere_in_view`] without the near plane: for shadow casters, which
/// shade what's in view from anywhere towards the light.
pub(crate) fn sphere_in_view_far(view_projection: &Mat4, centre: Vec3, radius: f32) -> bool {
    frustum_test(view_projection, centre, radius, false)
}

pub(crate) fn sphere_in_view(view_projection: &Mat4, centre: Vec3, radius: f32) -> bool {
    frustum_test(view_projection, centre, radius, true)
}

fn frustum_test(view_projection: &Mat4, centre: Vec3, radius: f32, near: bool) -> bool {
    let row = |i: usize| {
        let c = &view_projection.cols;
        [c[0][i], c[1][i], c[2][i], c[3][i]]
    };
    let (r0, r1, r2, r3) = (row(0), row(1), row(2), row(3));
    let add =
        |a: [f32; 4], b: [f32; 4], k: f32| std::array::from_fn::<f32, 4, _>(|i| a[i] + b[i] * k);
    // Left, right, bottom, top, near (depth 0) and far (depth 1).
    let planes = [
        add(r3, r0, 1.0),
        add(r3, r0, -1.0),
        add(r3, r1, 1.0),
        add(r3, r1, -1.0),
        r2,
        add(r3, r2, -1.0),
    ];
    planes.iter().enumerate().filter(|&(i, _)| near || i != 4).all(|(_, p)| {
        let n = Vec3::new(p[0], p[1], p[2]);
        let len = n.length();
        len == 0.0 || (n.dot(centre) + p[3]) / len >= -radius
    })
}

struct GpuMaterial {
    material: MeshMaterial,
    bind_group: wgpu::BindGroup,
}

/// The texture views a material's bind group is made from.
pub(crate) struct MaterialViews<'a> {
    pub base: Option<&'a wgpu::TextureView>,
    pub normal: Option<&'a wgpu::TextureView>,
    pub metallic: Option<&'a wgpu::TextureView>,
    pub occlusion: Option<&'a wgpu::TextureView>,
    pub emission: Option<&'a wgpu::TextureView>,
}

const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// Where one cascade's shadow map is seen from this frame, and how big a
/// texel is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ShadowView {
    pub view_projection: Mat4,
    /// The sphere the map covers, in the world: a map drawn for one
    /// sphere still serves any slice inside it.
    pub centre: Vec3,
    pub radius: f32,
    /// One texel's width in world units.
    pub texel: f32,
    /// How far ahead of the camera it reaches.
    pub split: f32,
}

/// Where the cascades end, nearest first: URP's "practical" split, halfway
/// between even and logarithmic spacing, so near slices stay small.
pub(crate) fn cascade_splits(near: f32, distance: f32, count: usize) -> Vec<f32> {
    let near = near.max(0.01);
    let far = distance.max(near * 2.0);
    (1..=count)
        .map(|i| {
            let t = i as f32 / count as f32;
            let log = near * (far / near).powf(t);
            let even = near + (far - near) * t;
            0.5 * log + 0.5 * even
        })
        .collect()
}

/// The textures and samplers the frame bind group holds besides the frame
/// uniform.
struct FrameParts {
    shadow_map: wgpu::TextureView,
    spot_map: wgpu::TextureView,
    shadow_sampler: wgpu::Sampler,
    panorama_sampler: wgpu::Sampler,
    /// Bound when there's no panorama.
    black: wgpu::TextureView,
    probe_sampler: wgpu::Sampler,
    joints: wgpu::Buffer,
    lights: wgpu::Buffer,
    instance_lights: wgpu::Buffer,
    clusters: wgpu::Buffer,
    cluster_indices: wgpu::Buffer,
    wind: wgpu::Buffer,
    sways: wgpu::Buffer,
    /// Volumetric clouds' noise: one-texel stand-ins until clouds are
    /// first wanted.
    clouds: crate::clouds::CloudNoise,
    cloud_sampler: wgpu::Sampler,
}

fn make_frame_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    buffer: &wgpu::Buffer,
    parts: &FrameParts,
    panorama: Option<&wgpu::TextureView>,
    probes: &wgpu::TextureView,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("mesh frame bind group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&parts.shadow_map),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(&parts.shadow_sampler),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(&parts.spot_map),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(panorama.unwrap_or(&parts.black)),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::Sampler(&parts.panorama_sampler),
            },
            wgpu::BindGroupEntry {
                binding: 6,
                resource: wgpu::BindingResource::TextureView(probes),
            },
            wgpu::BindGroupEntry {
                binding: 7,
                resource: wgpu::BindingResource::Sampler(&parts.probe_sampler),
            },
            wgpu::BindGroupEntry { binding: 8, resource: parts.joints.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 9, resource: parts.lights.as_entire_binding() },
            wgpu::BindGroupEntry {
                binding: 10,
                resource: parts.instance_lights.as_entire_binding(),
            },
            wgpu::BindGroupEntry { binding: 11, resource: parts.clusters.as_entire_binding() },
            wgpu::BindGroupEntry {
                binding: 12,
                resource: parts.cluster_indices.as_entire_binding(),
            },
            wgpu::BindGroupEntry { binding: 13, resource: parts.wind.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 18, resource: parts.sways.as_entire_binding() },
            wgpu::BindGroupEntry {
                binding: 14,
                resource: wgpu::BindingResource::TextureView(&parts.clouds.weather),
            },
            wgpu::BindGroupEntry {
                binding: 15,
                resource: wgpu::BindingResource::TextureView(&parts.clouds.shape),
            },
            wgpu::BindGroupEntry {
                binding: 16,
                resource: wgpu::BindingResource::TextureView(&parts.clouds.detail),
            },
            wgpu::BindGroupEntry {
                binding: 17,
                resource: wgpu::BindingResource::Sampler(&parts.cloud_sampler),
            },
        ],
    })
}

/// A spot light's shadow map view: a perspective frustum down its cone, a
/// little wider than the cone so its edge is covered, out to its range.
/// Also how wide a shadow texel is one unit from the light.
pub(crate) fn spot_shadow_view(position: Vec3, spot: &Spot, range: f32) -> (Mat4, f32) {
    let dir = spot.direction.normalize();
    let up = if dir.cross(Vec3::Y).length() < 1e-3 { Vec3::Z } else { Vec3::Y };
    let fov = (spot.outer_angle * 2.0 + 0.1).min(3.0);
    let near = (range * 0.005).max(0.02);
    let view = Mat4::look_at(position, position + dir, up);
    let projection = Mat4::perspective(fov, 1.0, near, range.max(near * 2.0));
    let texel = 2.0 * (fov * 0.5).tan() / LIGHT_SHADOW_SIZE as f32;
    (projection * view, texel)
}

/// A point light's six shadow map views, one per face of a cube round it
/// (+x, -x, +y, -y, +z, -z), each a little wider than 90° so filtering at a
/// face's edge stays on it. Also how wide a texel is one unit away.
pub(crate) fn point_shadow_views(position: Vec3, range: f32) -> ([Mat4; 6], f32) {
    let fov = 95f32.to_radians();
    let near = (range * 0.005).max(0.02);
    let projection = Mat4::perspective(fov, 1.0, near, range.max(near * 2.0));
    let faces = [
        (Vec3::X, -Vec3::Y),
        (-Vec3::X, -Vec3::Y),
        (Vec3::Y, Vec3::Z),
        (-Vec3::Y, -Vec3::Z),
        (Vec3::Z, -Vec3::Y),
        (-Vec3::Z, -Vec3::Y),
    ]
    .map(|(axis, up)| projection * Mat4::look_at(position, position + axis, up));
    (faces, 2.0 * (fov * 0.5).tan() / LIGHT_SHADOW_SIZE as f32)
}

/// The eight corners of the slice of `camera`'s view between `from` and `to`
/// ahead of it.
fn slice_corners(camera: &crate::Camera3D, from: f32, to: f32) -> [Vec3; 8] {
    let ahead = (camera.target - camera.eye).normalize();
    let right = ahead.cross(camera.up).normalize();
    let up = right.cross(ahead);
    let half = |d: f32| match camera.projection {
        crate::Projection::Perspective { fov_y } => (fov_y * 0.5).tan() * d,
        crate::Projection::Orthographic { height } => height * 0.5,
    };
    let mut corners = [Vec3::ZERO; 8];
    for (k, d) in [from, to].into_iter().enumerate() {
        let (h, w) = (half(d), half(d) * crate::VIEW_ASPECT);
        let centre = camera.eye + ahead * d;
        for (n, (sx, sy)) in
            [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].into_iter().enumerate()
        {
            corners[k * 4 + n] = centre + right * (w * sx) + up * (h * sy);
        }
    }
    corners
}

/// Each cascade's view for a camera: an orthographic box round the sphere
/// holding that slice of the camera's view, looking along the light, moved
/// only in whole texels (and sized in steps) so shadows don't crawl or
/// shimmer as the camera moves and turns.
/// How much bigger than its slice each cascade past the first is drawn.
const CASCADE_PADDING: f32 = 1.25;

pub(crate) fn shadow_views(camera: &crate::Camera3D, sun: &Sun) -> Vec<ShadowView> {
    let count = (sun.shadows.cascades as usize).clamp(1, MAX_CASCADES);
    let splits = cascade_splits(camera.near, sun.shadows.distance, count);
    let light = sun.direction.normalize();
    let up = if light.cross(Vec3::Y).length() < 1e-3 { Vec3::Z } else { Vec3::Y };
    // Looking along the light from the origin; each box is placed in that
    // view's space, snapped to texels.
    let view = Mat4::look_at(Vec3::ZERO, light, up);
    let mut from = camera.near;
    splits
        .into_iter()
        .enumerate()
        .map(|(i, split)| {
            let corners = slice_corners(camera, from, split);
            from = split;
            let centre = corners.iter().fold(Vec3::ZERO, |a, &c| a + c) * (1.0 / 8.0);
            let reach = corners.iter().map(|&c| (c - centre).length()).fold(0.0, f32::max);
            // Beyond the first, a quarter more than the slice needs, so the
            // map still covers it after the camera has moved a little and
            // needn't be drawn again (see `MeshPass::plan_shadow_cache`).
            let reach = if i == 0 { reach } else { reach * CASCADE_PADDING };
            // In sixteenths, so the size only changes in steps.
            let radius = ((reach * 16.0).ceil() / 16.0).max(0.25);
            let texel = 2.0 * radius / SHADOW_MAP_SIZE as f32;
            let c = view.transform_point(centre);
            let snap = |v: f32| (v / texel).floor() * texel;
            let (x, y) = (snap(c.x), snap(c.y));
            // From well behind the sphere (casters out of view still throw
            // shadows into it) to just past it.
            let (near, far) = (-c.z - radius * 4.0, -c.z + radius);
            let r = 1.0 / (near - far);
            let projection = Mat4 {
                cols: [
                    [1.0 / radius, 0.0, 0.0, 0.0],
                    [0.0, 1.0 / radius, 0.0, 0.0],
                    [0.0, 0.0, r, 0.0],
                    [-x / radius, -y / radius, near * r, 1.0],
                ],
            };
            ShadowView { view_projection: projection * view, centre, radius, texel, split }
        })
        .collect()
}
const INITIAL_CAPACITY: usize = 64;

/// What the last frame's mesh passes drew: actual draw calls and the
/// instances they covered, for the main views and for shadow maps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DrawStats {
    pub draw_calls: u32,
    pub instances_drawn: u32,
    pub shadow_draw_calls: u32,
    pub shadow_instances_drawn: u32,
    /// Of those draw calls, how many were indirect (culled on the GPU,
    /// whose instance counts the CPU never sees).
    pub gpu_draws: u32,
    /// Shadow maps left as they were, nothing they see having changed.
    pub shadow_maps_cached: u32,
}

/// A fast 64-bit hash for frame signatures (not for anything persistent).
#[derive(Clone)]
pub(crate) struct Hash64(u64);

impl Default for Hash64 {
    fn default() -> Self {
        Hash64(0xcbf2_9ce4_8422_2325)
    }
}

impl Hash64 {
    pub fn u64(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    pub fn bytes(&mut self, b: &[u8]) {
        let (chunks, rest) = b.as_chunks::<8>();
        for c in chunks {
            self.u64(u64::from_le_bytes(*c));
        }
        let mut last = [0u8; 8];
        last[..rest.len()].copy_from_slice(rest);
        self.u64(u64::from_le_bytes(last) ^ (b.len() as u64) << 56);
    }

    pub fn finish(&self) -> u64 {
        self.0
    }
}

/// One queued run of instances of a mesh with a material.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MeshDraw {
    pub run: u32,
    pub mesh: MeshId,
    /// Which of the mesh's submeshes.
    pub submesh: u32,
    pub material: MaterialId,
    pub start: u32,
    pub end: u32,
}

/// Everything the renderer needs to draw meshes.
pub(crate) struct MeshPass {
    /// Indexed by [`pipeline_index`].
    pipelines: [wgpu::RenderPipeline; PIPELINES],
    /// Cut-outs' depth prepass, single and double-sided.
    prepass_pipelines: [wgpu::RenderPipeline; 2],
    material_layout: wgpu::BindGroupLayout,
    samplers: [wgpu::Sampler; 2],
    /// White, for a material without a base map.
    white: wgpu::TextureView,
    /// Straight out, for a material without a normal map.
    flat: wgpu::TextureView,
    meshes: Vec<GpuMesh>,
    materials: Vec<GpuMaterial>,
    instances: Vec<MeshInstance>,
    /// This frame's joint matrices, for skinned draws.
    joint_data: Vec<[[f32; 4]; 4]>,
    joints_buffer: wgpu::Buffer,
    /// This frame's [`Sway`]s, which swaying instances index.
    sways: Vec<GpuSway>,
    sways_buffer: wgpu::Buffer,
    /// This frame's 3D lights, and each instance's own (up to
    /// [`LIGHTS_PER_OBJECT`] indices plus one, two to a `u32`).
    lights_buffer: wgpu::Buffer,
    instance_lights: Vec<[u32; 4]>,
    instance_lights_buffer: wgpu::Buffer,
    /// The main camera's light clusters: each one's (offset, count) into
    /// the list of light indices.
    cluster_buffer: wgpu::Buffer,
    cluster_index_buffer: wgpu::Buffer,
    /// The full-resolution target meshes are drawn into, in pixels.
    target_size: (u32, u32),
    /// Whether each instance is in its camera's view.
    visible: Vec<bool>,
    /// Each instance's bounding sphere in the world (centre, radius), for
    /// culling shadow casters.
    spheres: Vec<[f32; 4]>,
    /// Each instance's world box, half its size, about its sphere's
    /// centre; zero when unknown.
    boxes: Vec<[f32; 4]>,
    /// Counted as the frame's passes record.
    pub(crate) stats: std::cell::Cell<DrawStats>,
    /// Culling on the GPU, when the device can draw from it.
    gpu: Option<crate::gpu_cull::GpuCull>,
    /// Each shadow map's signature when last drawn (sun cascades, then
    /// spot lights): what it saw from where. A map whose signature hasn't
    /// changed still holds the right depths and isn't drawn again.
    shadow_signatures: [Option<u64>; MAX_CASCADES + LIGHT_SHADOW_MAPS],
    /// Which maps are drawn this frame.
    shadow_redraw: [bool; MAX_CASCADES + LIGHT_SHADOW_MAPS],
    /// Each cascade's view when last drawn, with the casters' signature.
    cascade_cache: [Option<(ShadowView, u64)>; MAX_CASCADES],
    /// Bumped whenever a mesh is loaded or replaced, for the signatures.
    mesh_generation: u64,
    /// For a level-of-detail mesh, the full mesh it stands in for (by
    /// index): the shadow cache counts a caster switching levels as the
    /// same caster, so moving the camera doesn't redraw every map.
    lod_of: Vec<u32>,
    buffer: wgpu::Buffer,
    capacity: usize,
    sun: Sun,
    cameras: Vec<GpuCamera>,
    lights: Vec<GpuLight>,
    frame_buffer: wgpu::Buffer,
    frame_bind_group: wgpu::BindGroup,
    /// The `Wind` uniform, bound in the frame and the shadow casters'
    /// groups, and what goes in it.
    wind_buffer: wgpu::Buffer,
    wind: Wind,
    /// The same with a stand-in for the probe faces, for capturing them.
    capture_bind_group: wgpu::BindGroup,
    /// Each slot's probe, and whether it's been captured.
    probes: [Option<(ReflectionProbe, bool)>; MAX_PROBES],
    /// The slots captured this frame.
    capturing: Vec<usize>,
    probe_texture: wgpu::Texture,
    probe_raw: wgpu::TextureView,
    probe_filtered: wgpu::Texture,
    probe_faces: wgpu::TextureView,
    probe_stand_in: wgpu::TextureView,
    probe_depth: wgpu::TextureView,
    capture_buffers: Vec<wgpu::Buffer>,
    capture_groups: Vec<wgpu::BindGroup>,
    /// Indexed by double-sidedness.
    capture_pipelines: [wgpu::RenderPipeline; 2],
    capture_sky_pipeline: wgpu::RenderPipeline,
    depth: wgpu::TextureView,
    shadow_pipeline: wgpu::RenderPipeline,
    /// Cut-outs' casters: their alpha test, so leaves' shadows have holes.
    shadow_clip_pipeline: wgpu::RenderPipeline,
    /// One layer per cascade, to draw into.
    shadow_layers: Vec<wgpu::TextureView>,
    /// Each cascade's view, for its casters.
    shadow_buffers: Vec<wgpu::Buffer>,
    shadow_bind_groups: Vec<wgpu::BindGroup>,
    /// This frame's cascades: none when the sun casts no shadows.
    shadow: Vec<ShadowView>,
    /// The camera they're fitted to: its eye and the way it looks.
    shadow_camera: (Vec3, Vec3),
    /// What the frame bind group is made from, to make it again for a new
    /// panorama.
    frame_parts: FrameParts,
    /// The environment's panorama, and how many mip levels it has.
    panorama: Option<crate::TextureId>,
    panorama_levels: Option<u32>,
    /// Whether the frame binds volumetric clouds' baked noise (not yet its
    /// stand-ins).
    cloud_noise_baked: bool,
    /// One layer per spot light shadow, to draw into.
    spot_layers: Vec<wgpu::TextureView>,
    /// This frame's spot light shadows: each one's view.
    spot_shadows: Vec<Mat4>,
    environment: Option<Environment>,
    sky_pipeline: wgpu::RenderPipeline,
    /// The camera the sky is drawn for this frame: its inverse
    /// view-projection and eye.
    sky: Option<(Mat4, Vec3)>,
    /// Kept to make the pipelines again when the sample count changes.
    format: wgpu::TextureFormat,
    frame_layout: wgpu::BindGroupLayout,
    /// Samples per pixel for mesh edges: 1 (none) or [`MSAA_SAMPLES`].
    samples: u32,
    msaa: Option<Msaa>,
    blit_layout: wgpu::BindGroupLayout,
    blit_pipeline: wgpu::RenderPipeline,
    /// Meshes drawn at the world's own resolution, when pixelated.
    pixel: Option<PixelTarget>,
    composite_layout: wgpu::BindGroupLayout,
    composite_pipeline: wgpu::RenderPipeline,
    /// Ambient occlusion's pipelines and targets, once a run has used it.
    ssao: Option<crate::ssao::Ssao>,
    /// Keeps each run's depth buffer after the run, for depth of field to
    /// read ([`MeshPass::run_depth`]).
    pub keep_depth: bool,
    /// How far along each view ray height fog starts: volumetric fog
    /// marches what's nearer, with shadows. 0 when it doesn't.
    pub volumetric_start: f32,
    /// This frame's ocean, the run it's drawn in and its camera.
    ocean: Option<(crate::ocean::Ocean, u32, crate::ocean::OceanView)>,
    /// Its pipelines and grid, once a frame has had one.
    ocean_pass: Option<crate::ocean::OceanPass>,
    /// An empty mesh, so a run with an ocean and no meshes is drawn.
    ocean_marker: Option<MeshId>,
    /// This frame's decals in view, then (after [`MeshPass::upload`]) in
    /// drawing order, with each stretch of one run and material.
    decals: Vec<crate::decals::Queued>,
    decal_batches: Vec<(u32, MaterialId, std::ops::Range<u32>)>,
    /// Their buffers and pipelines, once a frame has had one.
    decal_pass: Option<crate::decals::DecalPass>,
}

/// Where pixelated meshes are drawn: one texel per world pixel, then laid
/// over the world blown up with hard edges.
struct PixelTarget {
    /// Copied from for an ocean's refraction.
    color_texture: wgpu::Texture,
    color: wgpu::TextureView,
    depth: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
}

fn create_pixel_target(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
) -> PixelTarget {
    let extent = wgpu::Extent3d {
        width: crate::VIEW_WIDTH,
        height: crate::VIEW_HEIGHT,
        depth_or_array_layers: 1,
    };
    let make = |label, format, usage| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    };
    let texture = |label, format, usage| {
        make(label, format, usage).create_view(&wgpu::TextureViewDescriptor::default())
    };
    let color_texture = make(
        "pixel mesh colour",
        format,
        wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
    );
    let color = color_texture.create_view(&wgpu::TextureViewDescriptor::default());
    // Read by ambient occlusion.
    let depth = texture(
        "pixel mesh depth",
        DEPTH_FORMAT,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
    );
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("pixel mesh bind group"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(&color),
        }],
    });
    PixelTarget { color_texture, color, depth, bind_group }
}

/// How many samples a pixel gets for smooth mesh edges when antialiasing
/// is on.
pub const MSAA_SAMPLES: u32 = 4;

/// The multisampled targets a run of meshes draws into, and the copy of the
/// world it starts from. The world is copied, drawn into every sample, the
/// meshes drawn over it, and the samples averaged back into the world:
/// pixels with no mesh edge come back exactly as they were.
struct Msaa {
    color: wgpu::TextureView,
    depth: wgpu::TextureView,
    grab: wgpu::Texture,
    grab_bind_group: wgpu::BindGroup,
    size: (u32, u32),
}

fn create_msaa(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
    (width, height): (u32, u32),
    samples: u32,
) -> Msaa {
    let extent = wgpu::Extent3d { width, height, depth_or_array_layers: 1 };
    let texture = |label, format, sample_count, usage| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: extent,
            mip_level_count: 1,
            sample_count,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    };
    let color =
        texture("mesh msaa colour", format, samples, wgpu::TextureUsages::RENDER_ATTACHMENT);
    let depth = texture(
        "mesh msaa depth",
        DEPTH_FORMAT,
        samples,
        // Read by ambient occlusion.
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
    );
    let grab = texture(
        "mesh msaa grab",
        format,
        1,
        wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
    );
    let grab_view = grab.create_view(&wgpu::TextureViewDescriptor::default());
    let grab_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("mesh msaa grab bind group"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(&grab_view),
        }],
    });
    Msaa {
        color: color.create_view(&wgpu::TextureViewDescriptor::default()),
        depth: depth.create_view(&wgpu::TextureViewDescriptor::default()),
        grab,
        grab_bind_group,
        size: (width, height),
    }
}

/// How many pipelines [`pipeline_index`] picks between: double-sided,
/// transparent and additive by bit, then the two for opaque cut-outs.
const PIPELINES: usize = 10;

/// Whether a material is an opaque cut-out (leaves, grass, fences): drawn
/// after the solid meshes, in a depth prepass that tests its alpha and then
/// shaded where that left its depth.
fn is_cutout(material: &MeshMaterial) -> bool {
    material.alpha_clip > 0.0 && !material.transparent && !material.additive
}

fn pipeline_index(material: &MeshMaterial) -> usize {
    if is_cutout(material) {
        return 8 | usize::from(material.double_sided);
    }
    usize::from(material.double_sided)
        | (usize::from(material.transparent || material.additive) << 1)
        | (usize::from(material.additive) << 2)
}

impl MeshPass {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
        size: (u32, u32),
    ) -> Self {
        let frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mesh frame layout"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                joints_entry(8),
                storage_entry(9, wgpu::ShaderStages::FRAGMENT),
                storage_entry(10, wgpu::ShaderStages::VERTEX),
                storage_entry(11, wgpu::ShaderStages::FRAGMENT),
                storage_entry(12, wgpu::ShaderStages::FRAGMENT),
                // Foliage sways by it; volumetric fog reads its benders.
                uniform_entry(13, wgpu::ShaderStages::VERTEX_FRAGMENT),
                // The frame's sways, by instance.
                joints_entry(18),
                // Volumetric clouds' weather, shape and detail noise.
                filterable_entry(14, wgpu::TextureViewDimension::D2),
                filterable_entry(15, wgpu::TextureViewDimension::D3),
                filterable_entry(16, wgpu::TextureViewDimension::D3),
                wgpu::BindGroupLayoutEntry {
                    binding: 17,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let shadow_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("shadow cascades"),
            size: wgpu::Extent3d {
                width: SHADOW_MAP_SIZE,
                height: SHADOW_MAP_SIZE,
                depth_or_array_layers: MAX_CASCADES as u32,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let shadow_map = shadow_texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let shadow_layers: Vec<_> = (0..MAX_CASCADES as u32)
            .map(|layer| {
                shadow_texture.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    base_array_layer: layer,
                    array_layer_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        let spot_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("spot shadow maps"),
            size: wgpu::Extent3d {
                width: LIGHT_SHADOW_SIZE,
                height: LIGHT_SHADOW_SIZE,
                depth_or_array_layers: LIGHT_SHADOW_MAPS as u32,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let spot_map = spot_texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let spot_layers: Vec<_> = (0..LIGHT_SHADOW_MAPS as u32)
            .map(|layer| {
                spot_texture.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    base_array_layer: layer,
                    array_layer_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("shadow sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let lights_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("3d lights"),
            size: (MAX_LIGHTS_3D * std::mem::size_of::<GpuLight>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let instance_lights_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("each instance's lights"),
            size: (MAX_LIT_INSTANCES * std::mem::size_of::<[u32; 4]>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let cluster_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("light clusters"),
            size: (CLUSTERS * std::mem::size_of::<[u32; 2]>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let cluster_index_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("light cluster lists"),
            size: (CLUSTERS * LIGHTS_PER_CLUSTER * std::mem::size_of::<u32>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let joints_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("joint matrices"),
            size: (MAX_JOINT_MATRICES * std::mem::size_of::<[[f32; 4]; 4]>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sways_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sways"),
            size: (MAX_SWAYS * std::mem::size_of::<GpuSway>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let wind_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("wind"),
            size: std::mem::size_of::<WindUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let shadow_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shadow caster layout"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::VERTEX),
                joints_entry(1),
                uniform_entry(2, wgpu::ShaderStages::VERTEX),
                joints_entry(3),
            ],
        });
        let shadow_buffers: Vec<_> = (0..MAX_CASCADES + LIGHT_SHADOW_MAPS)
            .map(|_| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("shadow caster view"),
                    size: std::mem::size_of::<ShadowCasterView>() as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            })
            .collect();
        let shadow_bind_groups: Vec<_> = shadow_buffers
            .iter()
            .map(|buffer| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("shadow caster bind group"),
                    layout: &shadow_layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: joints_buffer.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wind_buffer.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: sways_buffer.as_entire_binding(),
                        },
                    ],
                })
            })
            .collect();
        let texture_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let material_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mesh material layout"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::FRAGMENT),
                texture_entry(1),
                texture_entry(2),
                texture_entry(4),
                texture_entry(5),
                texture_entry(6),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let frame_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("mesh frame"),
            size: std::mem::size_of::<FrameUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let panorama_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("panorama sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let black =
            crate::upload_texture(device, queue, &[0, 0, 0, 255], (1, 1), crate::TEXTURE_FORMAT);
        let probe_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("reflection probe sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let probe_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("reflection probe faces"),
            size: wgpu::Extent3d {
                width: PROBE_SIZE,
                height: PROBE_SIZE,
                depth_or_array_layers: (MAX_PROBES * 6) as u32,
            },
            mip_level_count: PROBE_LEVELS,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        // What the faces are captured into (with box-filtered mips, for the
        // prefilter to read), and the prefiltered faces the shader reads.
        let probe_raw = probe_texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let probe_filtered = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("reflection probe faces, prefiltered"),
            size: wgpu::Extent3d {
                width: PROBE_SIZE,
                height: PROBE_SIZE,
                depth_or_array_layers: (MAX_PROBES * 6) as u32,
            },
            mip_level_count: PROBE_LEVELS,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let probe_faces = probe_filtered.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        // Bound in place of the faces while they're being drawn into.
        let probe_stand_in = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("reflection probe stand-in"),
                size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                ..Default::default()
            });
        let probe_depth = create_depth(device, (PROBE_SIZE, PROBE_SIZE));
        let capture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("reflection probe capture layout"),
            entries: &[uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT)],
        });
        let capture_buffers: Vec<_> = (0..MAX_PROBES * 6)
            .map(|_| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("reflection probe face"),
                    size: std::mem::size_of::<GpuCapture>() as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            })
            .collect();
        let capture_groups: Vec<_> = capture_buffers
            .iter()
            .map(|buffer| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("reflection probe face bind group"),
                    layout: &capture_layout,
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: buffer.as_entire_binding(),
                    }],
                })
            })
            .collect();
        let frame_parts = FrameParts {
            shadow_map,
            spot_map,
            shadow_sampler,
            panorama_sampler,
            black,
            probe_sampler,
            joints: joints_buffer.clone(),
            lights: lights_buffer.clone(),
            instance_lights: instance_lights_buffer.clone(),
            clusters: cluster_buffer.clone(),
            cluster_indices: cluster_index_buffer.clone(),
            wind: wind_buffer.clone(),
            sways: sways_buffer.clone(),
            clouds: crate::clouds::CloudNoise::stand_in(device, queue),
            cloud_sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("cloud noise sampler"),
                address_mode_u: wgpu::AddressMode::Repeat,
                address_mode_v: wgpu::AddressMode::Repeat,
                address_mode_w: wgpu::AddressMode::Repeat,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                ..Default::default()
            }),
        };
        let frame_bind_group = make_frame_bind_group(
            device,
            &frame_layout,
            &frame_buffer,
            &frame_parts,
            None,
            &probe_faces,
        );
        let capture_bind_group = make_frame_bind_group(
            device,
            &frame_layout,
            &frame_buffer,
            &frame_parts,
            None,
            &probe_stand_in,
        );
        // Trilinear and anisotropic for smooth textures, so they stay crisp
        // at a glancing angle; nearest texel and nearest level for pixel art.
        let sampler = |filter, label| {
            let smooth = filter == wgpu::FilterMode::Linear;
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some(label),
                address_mode_u: wgpu::AddressMode::Repeat,
                address_mode_v: wgpu::AddressMode::Repeat,
                mag_filter: filter,
                min_filter: filter,
                mipmap_filter: if smooth {
                    wgpu::MipmapFilterMode::Linear
                } else {
                    wgpu::MipmapFilterMode::Nearest
                },
                anisotropy_clamp: if smooth { 16 } else { 1 },
                ..Default::default()
            })
        };
        let samplers = [
            sampler(wgpu::FilterMode::Linear, "mesh smooth sampler"),
            sampler(wgpu::FilterMode::Nearest, "mesh pixel sampler"),
        ];
        let samples = MSAA_SAMPLES;
        let shadow_clip_pipeline =
            create_shadow_pipeline(device, &shadow_layout, Some(&material_layout));
        let pipelines = create_pipelines(device, &frame_layout, &material_layout, format, samples);
        let prepass_pipelines =
            create_prepass_pipelines(device, &frame_layout, &material_layout, format, samples);
        let blit_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mesh msaa blit layout"),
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
        let white = crate::upload_texture(device, queue, &[255; 4], (1, 1), crate::TEXTURE_FORMAT);
        let flat = crate::upload_texture(
            device,
            queue,
            &[128, 128, 255, 255],
            (1, 1),
            crate::MATERIAL_FORMAT,
        );
        let capture_pipelines = [false, true].map(|double_sided| {
            create_pipeline(
                device,
                &frame_layout,
                &material_layout,
                format,
                double_sided,
                false,
                false,
                1,
                Some(&capture_layout),
                Variant::Clipping,
            )
        });
        let capture_sky_pipeline = create_capture_sky_pipeline(
            device,
            &frame_layout,
            &material_layout,
            &capture_layout,
            format,
        );
        let mut pass = MeshPass {
            pipelines,
            prepass_pipelines,
            material_layout,
            samplers,
            white,
            flat,
            meshes: Vec::new(),
            materials: Vec::new(),
            instances: Vec::with_capacity(INITIAL_CAPACITY),
            visible: Vec::with_capacity(INITIAL_CAPACITY),
            stats: Default::default(),
            spheres: Vec::with_capacity(INITIAL_CAPACITY),
            boxes: Vec::with_capacity(INITIAL_CAPACITY),
            joint_data: Vec::new(),
            joints_buffer,
            sways: Vec::new(),
            sways_buffer,
            lights_buffer,
            instance_lights: Vec::with_capacity(INITIAL_CAPACITY),
            instance_lights_buffer,
            cluster_buffer,
            cluster_index_buffer,
            target_size: size,
            buffer: create_mesh_instance_buffer(device, INITIAL_CAPACITY),
            gpu: crate::gpu_cull::GpuCull::new(device),
            shadow_signatures: [None; MAX_CASCADES + LIGHT_SHADOW_MAPS],
            shadow_redraw: [true; MAX_CASCADES + LIGHT_SHADOW_MAPS],
            cascade_cache: [None; MAX_CASCADES],
            mesh_generation: 0,
            lod_of: Vec::new(),
            capacity: INITIAL_CAPACITY,
            sun: Sun::default(),
            cameras: Vec::new(),
            lights: Vec::new(),
            frame_buffer,
            frame_bind_group,
            capture_bind_group,
            wind_buffer,
            wind: Wind::default(),
            probes: [None; MAX_PROBES],
            capturing: Vec::new(),
            capture_pipelines,
            capture_sky_pipeline,
            probe_texture,
            probe_raw,
            probe_filtered,
            probe_faces,
            probe_stand_in,
            probe_depth,
            capture_buffers,
            capture_groups,
            depth: create_depth(device, size),
            shadow_pipeline: create_shadow_pipeline(device, &shadow_layout, None),
            shadow_clip_pipeline,
            shadow_layers,
            shadow_buffers,
            shadow_bind_groups,
            shadow: Vec::new(),
            shadow_camera: (Vec3::ZERO, -Vec3::Z),
            frame_parts,
            cloud_noise_baked: false,
            panorama: None,
            panorama_levels: None,
            spot_layers,
            spot_shadows: Vec::new(),
            environment: None,
            sky_pipeline: create_sky_pipeline(device, &frame_layout, format),
            sky: None,
            format,
            samples,
            msaa: Some(create_msaa(device, &blit_layout, format, size, samples)),
            blit_pipeline: create_blit_pipeline(device, &blit_layout, format, samples),
            pixel: None,
            composite_pipeline: create_composite_pipeline(device, &blit_layout, format),
            composite_layout: blit_layout.clone(),
            blit_layout,
            frame_layout,
            ssao: None,
            keep_depth: false,
            volumetric_start: 0.0,
            ocean: None,
            ocean_pass: None,
            ocean_marker: None,
            decals: Vec::new(),
            decal_batches: Vec::new(),
            decal_pass: None,
        };
        // Material 0: what `Renderer::mesh` draws with.
        let none = MaterialViews {
            base: None,
            normal: None,
            metallic: None,
            occlusion: None,
            emission: None,
        };
        pass.create_material(device, &MeshMaterial::default(), none);
        pass
    }

    /// Makes the depth buffer match a new world target size.
    pub fn resize(&mut self, device: &wgpu::Device, size: (u32, u32)) {
        self.target_size = size;
        self.depth = create_depth(device, size);
        self.forget_occlusion_targets();
        if self.samples > 1 {
            self.msaa =
                Some(create_msaa(device, &self.blit_layout, self.format, size, self.samples));
        }
    }

    /// Smooths mesh edges with [`MSAA_SAMPLES`] samples a pixel, or not.
    pub fn set_antialiasing(&mut self, device: &wgpu::Device, on: bool, size: (u32, u32)) {
        let samples = if on { MSAA_SAMPLES } else { 1 };
        if samples == self.samples {
            return;
        }
        self.samples = samples;
        self.forget_occlusion_targets();
        self.pipelines = create_pipelines(
            device,
            &self.frame_layout,
            &self.material_layout,
            self.format,
            samples,
        );
        self.prepass_pipelines = create_prepass_pipelines(
            device,
            &self.frame_layout,
            &self.material_layout,
            self.format,
            samples,
        );
        self.blit_pipeline = create_blit_pipeline(device, &self.blit_layout, self.format, samples);
        self.msaa = on.then(|| create_msaa(device, &self.blit_layout, self.format, size, samples));
    }

    pub fn antialiasing(&self) -> bool {
        self.samples > 1
    }

    /// Draws meshes at the world's resolution (one texel per world pixel)
    /// with hard edges, to sit with pixel art; or at the screen's.
    /// Pixelated meshes aren't antialiased.
    pub fn set_pixelated(&mut self, device: &wgpu::Device, on: bool, size: (u32, u32)) {
        if on == self.pixel.is_some() {
            return;
        }
        self.forget_occlusion_targets();
        if on {
            self.set_antialiasing(device, false, size);
            self.pixel = Some(create_pixel_target(device, &self.composite_layout, self.format));
        } else {
            self.pixel = None;
        }
    }

    pub fn pixelated(&self) -> bool {
        self.pixel.is_some()
    }

    /// Ambient occlusion's targets hold the depth buffer: dropped when it's
    /// made again.
    fn forget_occlusion_targets(&mut self) {
        if let Some(ssao) = &mut self.ssao {
            ssao.forget_targets();
        }
    }

    /// Lays a pixelated run over the world, if it was one.
    fn finish_run(&self, encoder: &mut wgpu::CommandEncoder, target: &wgpu::TextureView) {
        let Some(pixel) = &self.pixel else { return };
        let mut pass = crate::begin_pass_linear(encoder, target, None, "pixel mesh composite");
        pass.set_pipeline(&self.composite_pipeline);
        pass.set_bind_group(0, &pixel.bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    pub fn load(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, data: &MeshData) -> MeshId {
        let id = MeshId(self.meshes.len());
        let mesh = upload(device, queue, data);
        self.meshes.push(mesh);
        self.mesh_generation += 1;
        id
    }

    pub fn replace(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        id: MeshId,
        data: &MeshData,
    ) {
        self.meshes[id.0] = upload(device, queue, data);
        self.mesh_generation += 1;
    }

    pub fn create_material(
        &mut self,
        device: &wgpu::Device,
        material: &MeshMaterial,
        views: MaterialViews,
    ) -> MaterialId {
        let gpu = self.make_material(device, material, views);
        self.materials.push(gpu);
        MaterialId(self.materials.len() - 1)
    }

    pub fn update_material(
        &mut self,
        device: &wgpu::Device,
        id: MaterialId,
        material: &MeshMaterial,
        views: MaterialViews,
    ) {
        let gpu = self.make_material(device, material, views);
        self.materials[id.0] = gpu;
    }

    pub fn material(&self, id: MaterialId) -> Option<&MeshMaterial> {
        self.materials.get(id.0).map(|m| &m.material)
    }

    /// The materials that use `texture`, to remake after it's replaced.
    pub fn materials_using(&self, texture: TextureId) -> Vec<MaterialId> {
        (0..self.materials.len())
            .filter(|&i| {
                let m = &self.materials[i].material;
                [m.base_map, m.normal_map, m.metallic_map, m.occlusion_map, m.emission_map]
                    .contains(&Some(texture))
            })
            .map(MaterialId)
            .collect()
    }

    fn make_material(
        &self,
        device: &wgpu::Device,
        material: &MeshMaterial,
        views: MaterialViews,
    ) -> GpuMaterial {
        let e = material.emission.to_linear();
        let k = material.emission_intensity;
        let uniform = MaterialUniform {
            base_color: material.base_color.to_linear(),
            emission: [e[0] * k, e[1] * k, e[2] * k, 1.0],
            params: [
                material.metallic.clamp(0.0, 1.0),
                material.smoothness.clamp(0.0, 1.0),
                material.alpha_clip,
                if material.shader == MeshShader::Unlit { 1.0 } else { 0.0 },
            ],
            uv: [material.tiling[0], material.tiling[1], material.offset[0], material.offset[1]],
            normal: [
                material.normal_strength,
                if views.normal.is_some() { 1.0 } else { 0.0 },
                if material.transparent || material.additive { 1.0 } else { 0.0 },
                0.0,
            ],
            maps: [
                if views.metallic.is_some() { 1.0 } else { 0.0 },
                if material.metallic_channels == MetallicChannels::Gltf { 1.0 } else { 0.0 },
                if views.occlusion.is_some() {
                    material.occlusion_strength.clamp(0.0, 1.0)
                } else {
                    0.0
                },
                0.0,
            ],
        };
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("mesh material"),
            size: std::mem::size_of::<MaterialUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM,
            mapped_at_creation: true,
        });
        buffer
            .slice(..)
            .get_mapped_range_mut()
            .expect("a new mapped buffer")
            .copy_from_slice(bytemuck::bytes_of(&uniform));
        buffer.unmap();
        let sampler = &self.samplers[usize::from(material.pixelated)];
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mesh material bind group"),
            layout: &self.material_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(views.base.unwrap_or(&self.white)),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(
                        views.normal.unwrap_or(&self.flat),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(
                        views.metallic.unwrap_or(&self.white),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(
                        views.occlusion.unwrap_or(&self.white),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::TextureView(
                        views.emission.unwrap_or(&self.white),
                    ),
                },
            ],
        });
        GpuMaterial { material: *material, bind_group }
    }

    pub fn set_sun(&mut self, sun: Sun) {
        self.sun = sun;
    }

    pub fn set_wind(&mut self, wind: Wind) {
        self.wind = wind;
    }

    /// This frame's wind.
    pub(crate) fn wind(&self) -> &Wind {
        &self.wind
    }

    /// The frame's bindings (camera, sun and its shadow cascades, lights
    /// and their clusters, wind) and their layout, for passes that read
    /// them as meshes do: volumetric fog.
    pub(crate) fn frame_binding(&self) -> (&wgpu::BindGroupLayout, &wgpu::BindGroup) {
        (&self.frame_layout, &self.frame_bind_group)
    }

    /// Puts a probe in `slot`, or takes it away; a new or changed probe is
    /// captured on the next frame.
    pub fn set_probe(&mut self, slot: usize, probe: Option<ReflectionProbe>) {
        let Some(current) = self.probes.get_mut(slot) else { return };
        *current = match (probe, *current) {
            (Some(p), Some((old, captured))) if p == old => Some((p, captured)),
            (Some(p), _) => Some((p, false)),
            (None, _) => None,
        };
    }

    /// Captures every probe again on the next frame.
    pub fn refresh_probes(&mut self) {
        for (_, captured) in self.probes.iter_mut().flatten() {
            *captured = false;
        }
    }

    /// Whether a probe will be captured this frame.
    pub fn will_capture(&self) -> bool {
        self.probes.iter().flatten().any(|(probe, captured)| !captured || probe.realtime)
    }

    /// Picks the probes to capture this frame (new, changed or realtime)
    /// and writes their faces' views. Before [`MeshPass::upload`].
    pub fn plan_captures(&mut self, queue: &wgpu::Queue) {
        self.capturing.clear();
        for slot in 0..MAX_PROBES {
            if let Some((probe, captured)) = &mut self.probes[slot]
                && (!*captured || probe.realtime)
            {
                *captured = true;
                let views = cube_views(probe.position, 0.05, 1000.0);
                for (face, vp) in views.iter().enumerate() {
                    let capture = GpuCapture {
                        view_projection: vp.cols,
                        inverse: vp.inverse().unwrap_or(Mat4::IDENTITY).cols,
                        eye: [probe.position.x, probe.position.y, probe.position.z, 1.0],
                    };
                    queue.write_buffer(
                        &self.capture_buffers[slot * 6 + face],
                        0,
                        bytemuck::bytes_of(&capture),
                    );
                }
                self.capturing.push(slot);
            }
        }
    }

    /// Draws the faces of the probes planned this frame: the background,
    /// then every opaque draw, lit. Returns the probe texture's layers to
    /// make mipmaps for.
    pub fn capture(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        draws: &[MeshDraw],
    ) -> Vec<std::ops::Range<u32>> {
        let mut layers = Vec::new();
        for &slot in &self.capturing {
            for face in 0..6 {
                let layer = (slot * 6 + face) as u32;
                let view = self.probe_texture.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    base_mip_level: 0,
                    mip_level_count: Some(1),
                    base_array_layer: layer,
                    array_layer_count: Some(1),
                    ..Default::default()
                });
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("reflection probe face"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &self.probe_depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Discard,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: crate::timing::render("reflection probe face"),
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_bind_group(0, &self.capture_bind_group, &[]);
                pass.set_bind_group(1, &self.materials[0].bind_group, &[]);
                pass.set_bind_group(2, &self.capture_groups[layer as usize], &[]);
                pass.set_pipeline(&self.capture_sky_pipeline);
                pass.draw(0..3, 0..1);
                pass.set_vertex_buffer(1, self.buffer.slice(..));
                for d in draws {
                    let material = &self.materials[d.material.0];
                    if material.material.transparent || material.material.additive {
                        continue;
                    }
                    let mesh = &self.meshes[d.mesh.0];
                    pass.set_pipeline(
                        &self.capture_pipelines[usize::from(material.material.double_sided)],
                    );
                    pass.set_bind_group(1, &material.bind_group, &[]);
                    pass.set_vertex_buffer(0, mesh.vertices.slice(..));
                    pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(self.indices_of(d), 0, d.start..d.end);
                }
            }
            layers.push((slot * 6) as u32..(slot * 6 + 6) as u32);
        }
        layers
    }

    /// What probe faces are captured into: box-filtered mips are made in
    /// it, for [`MeshPass::probe_prefilter`] to read.
    pub fn probe_texture(&self) -> &wgpu::Texture {
        &self.probe_texture
    }

    /// The captured faces (all layers and mips), and the texture their
    /// prefiltered levels go into.
    pub fn probe_prefilter(&self) -> (&wgpu::TextureView, &wgpu::Texture) {
        (&self.probe_raw, &self.probe_filtered)
    }

    /// Sets the environment; `panorama` is the mipmapped view of its
    /// panorama, if it has one, and how many levels that has.
    pub fn set_environment(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        environment: Option<Environment>,
        panorama: Option<(&wgpu::TextureView, u32)>,
    ) {
        let id = environment.and_then(|e| e.panorama).filter(|_| panorama.is_some());
        // Volumetric clouds' noise is baked and bound the first time
        // they're wanted.
        let bake = !self.cloud_noise_baked
            && environment.and_then(|e| e.clouds).is_some_and(|c| c.volumetric);
        if bake {
            self.frame_parts.clouds = crate::clouds::CloudNoise::new(device, queue);
            self.cloud_noise_baked = true;
        }
        if id != self.panorama || bake {
            self.panorama = id;
            self.panorama_levels = panorama.map(|(_, levels)| levels);
            let view = panorama.map(|(view, _)| view);
            let make = |probes| {
                make_frame_bind_group(
                    device,
                    &self.frame_layout,
                    &self.frame_buffer,
                    &self.frame_parts,
                    view,
                    probes,
                )
            };
            self.frame_bind_group = make(&self.probe_faces);
            self.capture_bind_group = make(&self.probe_stand_in);
        }
        self.environment = environment;
    }

    /// The environment's panorama, so it can be remade when its texture is.
    pub fn panorama(&self) -> Option<crate::TextureId> {
        self.panorama
    }

    /// Forgets the panorama's view, so the next `set_environment` binds the
    /// new one.
    pub fn panorama_replaced(&mut self) {
        self.panorama = None;
    }

    /// Whether this frame's drawn sky has volumetric clouds in it, to be
    /// marched over it.
    pub fn volumetric_clouds(&self) -> bool {
        self.sky.is_some()
            && self.cloud_noise_baked
            && self
                .environment
                .and_then(|e| e.clouds)
                .is_some_and(|c| c.volumetric && c.coverage > 0.0 && c.density > 0.0)
    }

    /// Notes the camera this frame's sky is drawn for; `false` if it can't
    /// be (no environment, or a camera that sees nothing).
    pub fn sky(&mut self, view_projection: &Mat4, eye: Vec3) -> bool {
        let Some(inverse) = view_projection.inverse() else { return false };
        if self.environment.is_none() {
            return false;
        }
        self.sky = Some((inverse, eye));
        true
    }

    /// Draws the sky over the whole of `pass`'s target.
    pub fn draw_sky(&self, pass: &mut wgpu::RenderPass) {
        if self.sky.is_none() {
            return;
        }
        pass.set_pipeline(&self.sky_pipeline);
        pass.set_bind_group(0, &self.frame_bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Queues a light for this frame; past [`MAX_LIGHTS_3D`] it's dropped.
    pub fn light(&mut self, light: &PointLight3D) {
        if self.lights.len() >= MAX_LIGHTS_3D {
            log::warn!("more than {MAX_LIGHTS_3D} 3D lights in a frame: dropped");
            return;
        }
        let [r, g, b, _] = light.color.to_linear();
        let i = light.intensity;
        let (direction, cone) = match light.spot {
            Some(spot) => {
                let d = spot.direction.normalize();
                let outer = spot.outer_angle.max(spot.inner_angle + 1e-3);
                let mut cone = [outer.cos(), spot.inner_angle.cos(), 0.0, 0.0];
                if light.shadows && self.spot_shadows.len() < LIGHT_SHADOW_MAPS {
                    let (view_projection, texel) =
                        spot_shadow_view(light.position, &spot, light.range);
                    self.spot_shadows.push(view_projection);
                    cone[2] = self.spot_shadows.len() as f32;
                    cone[3] = texel;
                }
                ([d.x, d.y, d.z, 1.0], cone)
            }
            None => {
                let mut cone = [-1.0, -1.0, 0.0, 0.0];
                if light.shadows && self.spot_shadows.len() + 6 <= LIGHT_SHADOW_MAPS {
                    let first = self.spot_shadows.len();
                    let (faces, texel) = point_shadow_views(light.position, light.range);
                    self.spot_shadows.extend(faces);
                    cone[2] = (first + 1) as f32;
                    cone[3] = texel;
                }
                ([0.0, -1.0, 0.0, 0.0], cone)
            }
        };
        let p = light.position;
        self.lights.push(GpuLight {
            position: [p.x, p.y, p.z, light.range.max(1e-3)],
            color: [r * i, g * i, b * i, 1.0],
            direction,
            cone,
        });
    }

    /// The camera index draws queued from now on use.
    pub fn camera(&mut self, view_projection: &Mat4, eye: Vec3) -> u32 {
        let camera =
            GpuCamera { view_projection: view_projection.cols, eye: [eye.x, eye.y, eye.z, 1.0] };
        if let Some(last) = self.cameras.last()
            && bytemuck::bytes_of(last) == bytemuck::bytes_of(&camera)
        {
            return self.cameras.len() as u32 - 1;
        }
        if self.cameras.len() == MAX_CAMERAS_3D {
            log::warn!("more than {MAX_CAMERAS_3D} 3D cameras in a frame: the last is replaced");
            self.cameras.pop();
        }
        self.cameras.push(camera);
        self.cameras.len() as u32 - 1
    }

    /// Queues one draw seen by `camera`; returns its instance index.
    pub fn push(
        &mut self,
        camera: u32,
        mesh: MeshId,
        model: &Mat4,
        tint: Color,
        flags: MeshFlags,
        joints: &[Mat4],
    ) -> u32 {
        // Its joint matrices, if it's skinned and they fit.
        let skin = if joints.is_empty() {
            -1.0
        } else if self.joint_data.len() + joints.len() > MAX_JOINT_MATRICES {
            log::warn!("more than {MAX_JOINT_MATRICES} joint matrices in a frame: bind pose");
            -1.0
        } else {
            let start = self.joint_data.len();
            self.joint_data.extend(joints.iter().map(|m| m.cols));
            start as f32
        };
        // Its bounds' sphere in the world (twice as big for a skinned mesh,
        // which moves past its bind pose), for lights and culling.
        let sphere = self.meshes.get(mesh.0).map(|m| {
            let (centre, radius) = m.bounds;
            let stretch = [Vec3::X, Vec3::Y, Vec3::Z]
                .map(|a| model.transform_vector(a).length())
                .into_iter()
                .fold(0.0, f32::max);
            let grow = if skin >= 0.0 { 2.0 } else { 1.0 };
            // A swaying one reaches a little past its still bounds.
            let reach = flags.sway.map_or(0.0, |s| s.height * 0.25 * (1.0 + s.bend));
            (model.transform_point(centre), radius * stretch * grow + reach)
        });
        // The lights that reach it.
        let lights = match sphere {
            Some((centre, radius)) if !self.lights.is_empty() => {
                pick_lights(&self.lights, centre, radius)
            }
            _ => [0; 4],
        };
        self.instance_lights.push(lights);
        // Seen at all? Instances out of view are still drawn into shadows.
        // Skinned ones move past their bind pose's bounds: always drawn.
        let visible = match (sphere, self.cameras.get(camera as usize)) {
            _ if flags.shadow_only => false,
            _ if skin >= 0.0 => true,
            (Some((centre, radius)), Some(c)) => {
                let vp = Mat4 { cols: c.view_projection };
                sphere_in_view(&vp, centre, radius)
            }
            _ => true,
        };
        self.visible.push(visible);
        self.spheres.push(match sphere {
            Some((c, r)) if skin < 0.0 => [c.x, c.y, c.z, r],
            // Unknown or skinned: never culled from shadows.
            _ => [0.0, 0.0, 0.0, f32::INFINITY],
        });
        // The box only ever narrows the sphere: zero (unknown) leaves it.
        let reach = flags.sway.map_or(0.0, |s| s.height * 0.25 * (1.0 + s.bend));
        self.boxes.push(match self.meshes.get(mesh.0) {
            Some(m) if skin < 0.0 => {
                let e = world_extent(model, m.extent) + Vec3::new(reach, reach, reach);
                [e.x, e.y, e.z, 0.0]
            }
            _ => [0.0; 4],
        });
        let [x, y, z] = model.normal_matrix();
        let flag = |on: bool| if on { 1.0 } else { 0.0 };
        // How it moves in the wind: a grass-like `wind` amount, or (as a
        // negative number) which entry of the frame's sway table it uses.
        // Shadow-only levels of detail stand still, so far shadows cache.
        // A plant that can't sway (only in shadows, or the table is full)
        // stands still altogether, pushed aside or not.
        let mut wind = f32::from(flags.wind.min(100)) / 100.0;
        let mut bends = flags.bends;
        if let Some(s) = flags.sway {
            if !flags.shadow_only && self.sways.len() < MAX_SWAYS {
                self.sways.push(GpuSway::new(&s));
                wind = -(self.sways.len() as f32);
            } else {
                bends = false;
            }
        }
        self.instances.push(MeshInstance {
            model: model.cols,
            normal: [
                [x[0], x[1], x[2], camera as f32],
                // 2: casts, but only into shadow maps.
                [
                    y[0],
                    y[1],
                    y[2],
                    flag(flags.cast_shadows) * if flags.shadow_only { 2.0 } else { 1.0 },
                ],
                [z[0], z[1], z[2], flag(flags.receive_shadows)],
            ],
            color: tint.to_linear(),
            skin: [skin, wind, if bends { 1.0 } else { 0.0 }, 0.0],
        });
        self.instances.len() as u32 - 1
    }

    /// Sets where this frame's shadow map looks from, for `camera` (the last
    /// one set), or none when the sun casts no shadows.
    pub fn plan_shadows(&mut self, camera: &crate::Camera3D) {
        let sun = &self.sun;
        let on = sun.shadows.enabled && sun.intensity > 0.0 && !self.instances.is_empty();
        self.shadow = if on { shadow_views(camera, sun) } else { Vec::new() };
        self.shadow_camera = (camera.eye, (camera.target - camera.eye).normalize());
    }

    pub fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        if self.instances.len() > self.capacity {
            self.capacity = self.instances.len().next_power_of_two();
            self.buffer = create_mesh_instance_buffer(device, self.capacity);
        }
        for (i, instance) in self.instances.iter_mut().enumerate() {
            instance.skin[3] = i as f32;
        }
        queue.write_buffer(&self.buffer, 0, bytemuck::cast_slice(&self.instances));
        if !self.sways.is_empty() {
            queue.write_buffer(&self.sways_buffer, 0, bytemuck::cast_slice(&self.sways));
        }
        if !self.joint_data.is_empty() {
            queue.write_buffer(&self.joints_buffer, 0, bytemuck::cast_slice(&self.joint_data));
        }
        let to_sun = (-self.sun.direction).normalize();
        let [r, g, b, _] = self.sun.color.to_linear();
        let i = self.sun.intensity;
        let mut uniform = FrameUniform {
            cameras: [GpuCamera::default(); MAX_CAMERAS_3D],
            to_sun: [to_sun.x, to_sun.y, to_sun.z, 0.0],
            sun_color: [r * i, g * i, b * i, 1.0],
            ambient: self.sun.ambient.to_linear(),
            counts: [self.lights.len() as u32, MAX_PROBES as u32, wind_clock(), 0],
            shadow_view_projection: std::array::from_fn(|i| {
                self.shadow.get(i).map_or(Mat4::IDENTITY, |s| s.view_projection).cols
            }),
            shadow_splits: std::array::from_fn(|i| self.shadow.get(i).map_or(0.0, |s| s.split)),
            shadow_texels: std::array::from_fn(|i| self.shadow.get(i).map_or(0.0, |s| s.texel)),
            shadow_eye: {
                let e = self.shadow_camera.0;
                [e.x, e.y, e.z, 1.0]
            },
            shadow_ahead: {
                let a = self.shadow_camera.1;
                [a.x, a.y, a.z, 0.0]
            },
            shadow: if self.shadow.is_empty() {
                [0.0; 4]
            } else {
                [
                    1.0,
                    self.sun.shadows.strength.clamp(0.0, 1.0),
                    1.0 / SHADOW_MAP_SIZE as f32,
                    self.shadow.len() as f32,
                ]
            },
            shadow_bias: [self.sun.shadows.normal_bias, self.sun.shadows.depth_bias, 0.0, 0.0],
            env_sky: [0.0; 4],
            env_horizon: [0.0; 4],
            env_ground: [0.0; 4],
            env: [0.0; 4],
            env_panorama: [0.0; 4],
            fog_color: [0.0; 4],
            fog: [0.0; 4],
            sky_inverse: self.sky.map_or(Mat4::IDENTITY, |(m, _)| m).cols,
            sky_eye: self.sky.map_or([0.0; 4], |(_, e)| [e.x, e.y, e.z, 1.0]),
            spot_shadow_view_projection: std::array::from_fn(|i| {
                self.spot_shadows.get(i).map_or(Mat4::IDENTITY, |m| *m).cols
            }),
            cluster: [0.0; 4],
            cluster_axis: [0.0; 4],
            sky_sun: [0.0; 4],
            sky_moon: [0.0; 4],
            sky_glow: [0.0; 4],
            clouds: [0.0; 4],
            clouds_move: [0.0; 4],
            cloud_color: [0.0; 4],
            clouds_shape: [0.0; 4],
            height_fog: [0.0; 4],
            height_fog_color: [0.0; 4],
            height_fog_range: [0.0; 4],
            probes: std::array::from_fn(|slot| match self.probes[slot] {
                Some((p, captured)) => GpuProbe {
                    centre: [p.position.x, p.position.y, p.position.z, p.intensity],
                    extents: [
                        p.half_extents.x.abs(),
                        p.half_extents.y.abs(),
                        p.half_extents.z.abs(),
                        if p.box_projection { 1.0 } else { 0.0 },
                    ],
                    params: [
                        p.blend_distance.max(0.0),
                        PROBE_LEVELS as f32,
                        slot as f32,
                        if captured { 1.0 } else { 0.0 },
                    ],
                },
                None => GpuProbe::default(),
            }),
        };
        if let Some(env) = self.environment {
            let scaled = |c: Color| {
                let [r, g, b, _] = c.to_linear();
                [r * env.intensity, g * env.intensity, b * env.intensity, 1.0]
            };
            uniform.env_sky = scaled(env.sky);
            uniform.env_horizon = scaled(env.horizon);
            uniform.env_ground = scaled(env.ground);
            let disc = if env.sun_size > 0.0 { env.sun_size.to_radians().cos() } else { 2.0 };
            let panorama = self.panorama_levels.is_some();
            uniform.env =
                [1.0, env.reflections.clamp(0.0, 1.0), disc, if panorama { 1.0 } else { 0.0 }];
            if let Some(fog) = env.fog {
                let [r, g, b, _] = fog.color.to_linear();
                let (mode, params) = match fog.mode {
                    FogMode::Linear { start, end } => {
                        (1.0, [start, end.max(start + 1e-3), 0.0, 0.0])
                    }
                    FogMode::Exponential { density } => (2.0, [0.0, 0.0, density.max(0.0), 0.0]),
                    FogMode::ExponentialSquared { density } => {
                        (3.0, [0.0, 0.0, density.max(0.0), 0.0])
                    }
                };
                uniform.fog_color = [r, g, b, mode];
                uniform.fog = params;
            }
            uniform.env_panorama =
                [self.panorama_levels.unwrap_or(1) as f32, env.intensity, 0.0, 0.0];
            if let Some(h) = env.height_fog.filter(|h| h.density > 0.0) {
                let [r, g, b, _] = h.color.to_linear();
                uniform.height_fog = [h.density, h.height, h.falloff.max(0.0), 1.0];
                uniform.height_fog_color = [r, g, b, h.anisotropy.clamp(-0.95, 0.95)];
                uniform.height_fog_range =
                    [self.volumetric_start.max(0.0), crate::volumetric::SKY_DISTANCE, 0.0, 0.0];
            }
            if let Some(c) = env.celestial {
                let (sun, moon) = (c.sun.normalize(), c.moon.normalize());
                let [r, g, b, _] = c.glow.to_linear();
                let k = c.glow_strength.max(0.0);
                uniform.sky_sun = [sun.x, sun.y, sun.z, 1.0];
                uniform.sky_moon = [moon.x, moon.y, moon.z, c.moon_brightness.max(0.0)];
                uniform.sky_glow = [r * k, g * k, b * k, c.stars.clamp(0.0, 1.0)];
                uniform.clouds_move[3] = c.time;
            }
            if let Some(c) = env.clouds.filter(|c| c.coverage > 0.0 && c.density > 0.0) {
                uniform.clouds = [
                    c.coverage.clamp(0.0, 1.0),
                    c.density.clamp(0.0, 1.0),
                    c.height,
                    1.0 / c.scale.max(0.01),
                ];
                let volumetric = c.volumetric && self.cloud_noise_baked;
                // Kept small, so the noise doesn't lose precision far out;
                // volumetric clouds' noise repeats every 3072 scales.
                let period = if volumetric { 3072.0 } else { 4096.0 };
                let wrap = |v: f32| v.rem_euclid(c.scale.max(0.01) * period);
                uniform.clouds_move =
                    [wrap(c.offset[0]), wrap(c.offset[1]), c.shadows.clamp(0.0, 1.0), c.time];
                let [r, g, b, _] = c.color.to_linear();
                uniform.cloud_color = [r, g, b, 1.0];
                if volumetric {
                    uniform.clouds_shape =
                        [c.thickness.max(1.0), c.cloud_type.clamp(0.0, 1.0), 1.0, 0.0];
                }
            }
        }
        // Only the nearest cascade shows swaying plants' shadows moving:
        // the rest (and spot lights' maps) draw them still, and stay cached.
        for (i, (s, buffer)) in self.shadow.iter().zip(&self.shadow_buffers).enumerate() {
            let view = ShadowCasterView::new(s.view_projection, i == 0);
            queue.write_buffer(buffer, 0, bytemuck::bytes_of(&view));
        }
        for (m, buffer) in self.spot_shadows.iter().zip(&self.shadow_buffers[MAX_CASCADES..]) {
            queue.write_buffer(buffer, 0, bytemuck::bytes_of(&ShadowCasterView::new(*m, false)));
        }
        uniform.cameras[..self.cameras.len()].copy_from_slice(&self.cameras);
        if !self.lights.is_empty() {
            queue.write_buffer(&self.lights_buffer, 0, bytemuck::cast_slice(&self.lights));
            if let Some(main) = self.cameras.first() {
                let vp = Mat4 { cols: main.view_projection };
                let eye = Vec3::new(main.eye[0], main.eye[1], main.eye[2]);
                let (grid, indices, forward) = build_clusters(&self.lights, &vp, eye);
                queue.write_buffer(&self.cluster_buffer, 0, bytemuck::cast_slice(&grid));
                let fits = indices.len().min(CLUSTERS * LIGHTS_PER_CLUSTER);
                if fits > 0 {
                    let list = bytemuck::cast_slice(&indices[..fits]);
                    queue.write_buffer(&self.cluster_index_buffer, 0, list);
                }
                let (w, h) = if self.pixel.is_some() {
                    (crate::VIEW_WIDTH, crate::VIEW_HEIGHT)
                } else {
                    self.target_size
                };
                uniform.cluster = [w as f32, h as f32, 1.0, 0.0];
                uniform.cluster_axis = [forward.x, forward.y, forward.z, 0.0];
            }
        }
        let lit = self.instance_lights.len().min(MAX_LIT_INSTANCES);
        if lit > 0 {
            let lists = bytemuck::cast_slice(&self.instance_lights[..lit]);
            queue.write_buffer(&self.instance_lights_buffer, 0, lists);
        }
        queue.write_buffer(&self.frame_buffer, 0, bytemuck::bytes_of(&uniform));
        let wind = WindUniform::new(&self.wind);
        queue.write_buffer(&self.wind_buffer, 0, bytemuck::bytes_of(&wind));
        self.upload_decals(device, queue);
    }

    /// Queues a decal for run `run`, seen by `camera`, if it's in view.
    pub fn decal(&mut self, camera: u32, run: u32, decal: &crate::decals::Decal) {
        let Some(c) = self.cameras.get(camera as usize) else { return };
        let eye = Vec3::new(c.eye[0], c.eye[1], c.eye[2]);
        if !crate::decals::in_view(decal, &Mat4 { cols: c.view_projection }, eye) {
            return;
        }
        if self.decals.len() >= crate::decals::MAX_DECALS {
            log::warn!(
                "more than {} decals in a frame: the rest are dropped",
                crate::decals::MAX_DECALS
            );
            return;
        }
        self.decals.push(crate::decals::Queued { decal: *decal, camera, run });
    }

    /// Puts this frame's decals in order and uploads them, with their
    /// lights and each camera's inverse view-projection. Nothing without
    /// any.
    fn upload_decals(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        if self.decals.is_empty() {
            return;
        }
        self.decal_batches = crate::decals::order(&mut self.decals);
        let gpu: Vec<crate::decals::GpuDecal> = self
            .decals
            .iter()
            .map(|q| {
                let lights = if self.lights.is_empty() {
                    [0; 4]
                } else {
                    let (centre, radius) = crate::decals::bounds(&q.decal.model);
                    pick_lights(&self.lights, centre, radius)
                };
                crate::decals::GpuDecal::new(q, lights)
            })
            .collect();
        let inverses: Vec<[[f32; 4]; 4]> = self
            .cameras
            .iter()
            .map(|c| Mat4 { cols: c.view_projection }.inverse().unwrap_or(Mat4::IDENTITY).cols)
            .collect();
        let pass = self.decal_pass.get_or_insert_with(|| crate::decals::DecalPass::new(device));
        pass.upload(device, queue, &gpu, &inverses);
    }

    /// Draws run `run`'s decals over its opaque meshes, reading its depth.
    fn draw_decals(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        run: u32,
    ) {
        let samples = if self.pixel.is_some() { 1 } else { self.samples };
        let Some(pass) = &mut self.decal_pass else { return };
        pass.prepare(device, &self.frame_layout, &self.material_layout, self.format, samples);
        let (color, depth) = match (&self.pixel, &self.msaa) {
            (Some(pixel), _) => (&pixel.color, &pixel.depth),
            (None, Some(msaa)) => (&msaa.color, &msaa.depth),
            (None, None) => (target, &self.depth),
        };
        let Some(pass) = &self.decal_pass else { return };
        let Some((pipeline, group)) = pass.bind(device, samples, depth) else { return };
        let mut render = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("decal pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: color,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: crate::timing::render("decal pass"),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        render.set_pipeline(pipeline);
        render.set_bind_group(0, &self.frame_bind_group, &[]);
        render.set_bind_group(2, &group, &[]);
        for (_, material, range) in self.decal_batches.iter().filter(|b| b.0 == run) {
            let Some(m) = self.materials.get(material.0) else { continue };
            render.set_bind_group(1, &m.bind_group, &[]);
            render.draw(0..36, range.clone());
        }
    }

    /// Whether run `run` has decals to draw this frame.
    fn has_decals(&self, run: u32) -> bool {
        self.decal_batches.iter().any(|b| b.0 == run)
    }

    /// Draws every opaque draw that casts shadows into the shadow map, if the
    /// sun casts shadows this frame.
    /// The smallest caster radius worth drawing into shadow map `map`, in
    /// world units: half a texel's width less and its shadow is too small
    /// to see. Spot lights' texels vary with distance: none culled there.
    pub(crate) fn min_caster_radius(&self, map: usize) -> f32 {
        if map < MAX_CASCADES { self.shadow.get(map).map_or(0.0, |s| s.texel) } else { 0.0 }
    }

    /// Marks `lod` as a simpler stand-in for `full`.
    pub(crate) fn set_lod_of(&mut self, lod: MeshId, full: MeshId) {
        if self.lod_of.len() <= lod.0 {
            let start = self.lod_of.len();
            self.lod_of.extend((start..=lod.0).map(|i| i as u32));
        }
        self.lod_of[lod.0] = full.0 as u32;
    }

    /// Decides which shadow maps need drawing this frame: those whose view,
    /// casters or meshes changed since they were last drawn. Casters that
    /// move every frame on their own (grass swaying in the wind, skinned)
    /// mean every map is drawn; plants swaying about a pivot
    /// ([`MeshFlags::sway`]) move in the nearest cascade only, which is
    /// drawn every frame while there are any, and stand still in the rest.
    pub(crate) fn plan_shadow_cache(&mut self, draws: &[MeshDraw]) {
        let casts = |i: &MeshInstance| i.normal[1][3] != 0.0;
        let moving = self.instances.iter().any(|i| {
            casts(i)
                && (i.skin[0] >= 0.0 || i.skin[1] > 0.0 || (i.skin[2] > 0.0 && i.skin[1] >= 0.0))
        });
        let swaying = self.instances.iter().any(|i| casts(i) && i.skin[1] < 0.0);
        let mut casters = Hash64::default();
        if !moving {
            casters.u64(self.mesh_generation);
            // Each casting instance with its mesh, summed: the same casters
            // in any order (culling reorders them) sign the same.
            let mut sum = 0u64;
            for d in draws {
                let m = &self.materials[d.material.0].material;
                if m.transparent || m.additive {
                    continue;
                }
                let family = self.lod_of.get(d.mesh.0).map_or(d.mesh.0, |&f| f as usize);
                let part = family as u64 | u64::from(d.submesh) << 40;
                for instance in &self.instances[d.start as usize..d.end as usize] {
                    if instance.normal[1][3] == 0.0 {
                        continue;
                    }
                    let mut h = Hash64::default();
                    h.u64(part);
                    // Everything but its index in the frame, and whether
                    // cameras see it (shadow-only casters cast the same).
                    let mut instance = *instance;
                    instance.normal[1][3] = 1.0;
                    // Cached maps draw swaying plants still: whether it
                    // sways (it doesn't in shadows only), which sway it
                    // reads, and whether it's pushed don't change them.
                    if instance.skin[1] < 0.0 {
                        instance.skin[1] = 0.0;
                        instance.skin[2] = 0.0;
                    }
                    let bytes: &[u8] = bytemuck::bytes_of(&instance);
                    h.bytes(&bytes[..bytes.len() - 4]);
                    sum = sum.wrapping_add(h.finish());
                }
            }
            casters.u64(sum);
            casters.bytes(bytemuck::bytes_of(&[
                self.sun.shadows.depth_bias,
                self.sun.shadows.normal_bias,
                self.sun.direction.x,
                self.sun.direction.y,
                self.sun.direction.z,
                self.shadow.len() as f32,
            ]));
        }
        let signature = casters.finish();
        // The sun's cascades: one drawn for a sphere that still holds this
        // frame's slice, with the same casters and light, is used as it is.
        for i in 0..MAX_CASCADES {
            let Some(view) = self.shadow.get(i).copied() else {
                self.cascade_cache[i] = None;
                continue;
            };
            let reuse = match self.cascade_cache[i] {
                // Swaying plants move in the nearest cascade.
                _ if i == 0 && swaying => false,
                Some((old, s)) if !moving && !self.instances.is_empty() && s == signature => {
                    let needed = if i == 0 { view.radius } else { view.radius / CASCADE_PADDING };
                    (view.centre - old.centre).length() + needed <= old.radius
                }
                _ => false,
            };
            if reuse {
                let (old, _) = self.cascade_cache[i].expect("matched above");
                // Its own split: which slice it serves is this frame's.
                self.shadow[i] = ShadowView { split: view.split, ..old };
                self.shadow_redraw[i] = false;
            } else {
                self.cascade_cache[i] = (!moving).then_some((view, signature));
                self.shadow_redraw[i] = true;
            }
        }
        // Spot lights' maps: by their view.
        let views: Vec<(usize, Mat4)> =
            self.spot_shadows.iter().enumerate().map(|(i, m)| (MAX_CASCADES + i, *m)).collect();
        self.shadow_redraw[MAX_CASCADES..MAX_CASCADES + LIGHT_SHADOW_MAPS].fill(true);
        for (map, vp) in views {
            if moving || self.instances.is_empty() {
                self.shadow_signatures[map] = None;
                continue;
            }
            let mut h = Hash64(signature);
            h.bytes(bytemuck::cast_slice(&vp.cols));
            let signature = h.finish();
            self.shadow_redraw[map] = self.shadow_signatures[map] != Some(signature);
            self.shadow_signatures[map] = Some(signature);
        }
    }

    /// Whether shadow map `map` is drawn this frame.
    pub(crate) fn shadow_redrawn(&self, map: usize) -> bool {
        self.shadow_redraw.get(map).copied().unwrap_or(true)
    }

    /// Culls this frame's opaque instances on the GPU for the camera
    /// (phase one) and every shadow map, if it can: see [`crate::gpu_cull`].
    pub(crate) fn cull_on_gpu(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        draws: &[MeshDraw],
    ) {
        if self.gpu.is_none() {
            return;
        }
        let opaque: Vec<&MeshDraw> = draws
            .iter()
            .filter(|d| d.start < d.end)
            .filter(|d| {
                let m = &self.materials[d.material.0].material;
                !(m.transparent || m.additive)
            })
            .collect();
        let ranges: Vec<(u32, u32, u32, u32)> = opaque
            .iter()
            .map(|d| {
                let indices = self.meshes[d.mesh.0]
                    .submeshes
                    .get(d.submesh as usize)
                    .cloned()
                    .unwrap_or(0..0);
                (d.start, d.end, indices.start, indices.end - indices.start)
            })
            .collect();
        let camera =
            (self.cameras.len() == 1).then(|| (Mat4 { cols: self.cameras[0].view_projection }, 0));
        let mut runs: Vec<u32> = opaque.iter().map(|d| d.run).collect();
        runs.dedup();
        runs.sort_unstable();
        runs.dedup();
        let hiz_run = (runs.len() == 1 && self.pixel.is_none()).then(|| runs[0]);
        let shadows: Vec<(usize, Mat4, f32)> = self
            .shadow
            .iter()
            .enumerate()
            .map(|(i, s)| (i, s.view_projection))
            .chain(self.spot_shadows.iter().enumerate().map(|(i, m)| (MAX_CASCADES + i, *m)))
            .filter(|&(map, _)| self.shadow_redrawn(map))
            .map(|(map, vp)| (map, vp, self.min_caster_radius(map)))
            .collect();
        let Some(gpu) = &mut self.gpu else { return };
        gpu.begin_frame(
            device,
            queue,
            encoder,
            &self.buffer,
            &self.spheres,
            &self.boxes,
            &ranges,
            camera,
            &shadows,
            hiz_run,
        );
    }

    /// Instances each GPU-culled view drew in the last frame (see
    /// [`crate::gpu_cull::GpuCull::read_counts`]).
    pub(crate) fn culled_counts(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> Vec<u64> {
        self.gpu.as_ref().map_or_else(Vec::new, |g| g.read_counts(device, queue))
    }

    /// Draws a run's opaque draws from the GPU's culled copies for a view
    /// slot; returns the draws it couldn't (not culled on the GPU).
    fn draw_culled<'d>(
        &self,
        pass: &mut wgpu::RenderPass,
        draws: &'d [MeshDraw],
        slot: u32,
    ) -> Vec<&'d MeshDraw> {
        let Some(gpu) = self.gpu.as_ref().filter(|g| g.active) else {
            return draws.iter().filter(|d| !self.is_transparent(d)).collect();
        };
        let mut rest = Vec::new();
        let mut cutouts = Vec::new();
        pass.set_vertex_buffer(1, gpu.dst.slice(..));
        let indirect = |pass: &mut wgpu::RenderPass, d: &MeshDraw, id: u32, pipeline| {
            let (mesh, material) = (&self.meshes[d.mesh.0], &self.materials[d.material.0]);
            pass.set_pipeline(pipeline);
            pass.set_bind_group(1, &material.bind_group, &[]);
            pass.set_vertex_buffer(0, mesh.vertices.slice(..));
            pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed_indirect(&gpu.args, gpu.args_offset(slot, id));
            let mut s = self.stats.get();
            s.draw_calls += 1;
            s.gpu_draws += 1;
            self.stats.set(s);
        };
        for d in draws.iter().filter(|d| !self.is_transparent(d)) {
            let Some(id) = gpu.draw_id(d.start).filter(|_| d.start < d.end) else {
                rest.push(d);
                continue;
            };
            let material = &self.materials[d.material.0].material;
            if is_cutout(material) {
                cutouts.push((d, id));
                continue;
            }
            indirect(pass, d, id, &self.pipelines[pipeline_index(material)]);
        }
        // Cut-outs after the solid meshes: every one's depth, then their
        // shading, which only draws the pixels still in sight.
        for &(d, id) in &cutouts {
            let material = &self.materials[d.material.0].material;
            let pipeline = &self.prepass_pipelines[usize::from(material.double_sided)];
            indirect(pass, d, id, pipeline);
        }
        for &(d, id) in &cutouts {
            let material = &self.materials[d.material.0].material;
            indirect(pass, d, id, &self.pipelines[pipeline_index(material)]);
        }
        pass.set_vertex_buffer(1, self.buffer.slice(..));
        rest
    }

    /// Whether this run is drawn in two phases, with occlusion culling.
    fn occlusion_run(&self, draws: &[MeshDraw]) -> bool {
        let run = draws.iter().find(|d| d.start < d.end).map(|d| d.run);
        self.gpu.as_ref().is_some_and(|g| g.active && run.is_some() && g.hiz_run == run)
    }

    /// Occlusion culling's phase two for a run phase one has drawn: builds
    /// the Hi-Z from its depth and culls what waited.
    fn cull_phase_two(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        let (depth, size, multisampled) = match (&self.pixel, &self.msaa) {
            (Some(pixel), _) => (&pixel.depth, (crate::VIEW_WIDTH, crate::VIEW_HEIGHT), false),
            (None, Some(msaa)) => (&msaa.depth, msaa.size, true),
            (None, None) => (&self.depth, self.target_size, false),
        };
        let Some(gpu) = &mut self.gpu else { return };
        gpu.phase_two(device, queue, encoder, &self.buffer, depth, size, multisampled);
    }

    pub fn draw_shadows(&self, encoder: &mut wgpu::CommandEncoder, draws: &[MeshDraw]) {
        // With nothing to cast, lights' maps are still cleared (to nothing
        // in the way): the ocean and fog read them.
        let empty = self.instances.is_empty();
        if empty && self.spot_shadows.is_empty() {
            return;
        }
        // The sun's cascades, then each spot light's map: the same casters
        // through a different view each.
        let cascades = if empty { 0 } else { self.shadow.len() };
        let maps = (0..cascades).map(|i| (&self.shadow_layers[i], i)).chain(
            self.spot_shadows
                .iter()
                .enumerate()
                .map(|(i, _)| (&self.spot_layers[i], MAX_CASCADES + i)),
        );
        for (layer, cascade) in maps {
            // Unchanged since it was drawn: it still holds the right depths.
            if !empty && !self.shadow_redrawn(cascade) {
                let mut st = self.stats.get();
                st.shadow_maps_cached += 1;
                self.stats.set(st);
                continue;
            }
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("shadow pass"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: layer,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: crate::timing::render("shadow pass"),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if empty {
                continue;
            }
            pass.set_pipeline(&self.shadow_pipeline);
            pass.set_bind_group(0, &self.shadow_bind_groups[cascade], &[]);
            pass.set_vertex_buffer(1, self.buffer.slice(..));
            // Which instances cast into this map: shadow casters whose
            // sphere is inside the map's view, ignoring its near plane (a
            // caster between the sun and the view still shades it).
            let view = if cascade < MAX_CASCADES {
                self.shadow.get(cascade).map(|s| s.view_projection)
            } else {
                self.spot_shadows.get(cascade - MAX_CASCADES).copied()
            };
            let all_on_gpu =
                self.gpu.as_ref().is_some_and(|g| g.active && g.shadow_slot(cascade).is_some());
            let min_radius = self.min_caster_radius(cascade);
            let casts: Vec<bool> = if all_on_gpu {
                Vec::new()
            } else {
                self.instances
                    .iter()
                    .zip(&self.spheres)
                    .map(|(instance, s)| {
                        instance.normal[1][3] != 0.0
                            && s[3] >= min_radius
                            && (s[3].is_infinite()
                                || view.is_none_or(|vp| {
                                    sphere_in_view_far(&vp, Vec3::new(s[0], s[1], s[2]), s[3])
                                }))
                    })
                    .collect()
            };
            let gpu = self
                .gpu
                .as_ref()
                .filter(|g| g.active)
                .and_then(|g| g.shadow_slot(cascade).map(|slot| (g, slot)));
            // Cut-outs cast through their alpha test, the rest depth alone.
            let mut clipping = false;
            for d in draws {
                let material = &self.materials[d.material.0];
                let m = &material.material;
                if m.transparent || m.additive {
                    continue;
                }
                let cutout = is_cutout(m);
                if cutout != clipping {
                    clipping = cutout;
                    pass.set_pipeline(if cutout {
                        &self.shadow_clip_pipeline
                    } else {
                        &self.shadow_pipeline
                    });
                }
                if cutout {
                    pass.set_bind_group(1, &material.bind_group, &[]);
                }
                let mesh = &self.meshes[d.mesh.0];
                if let Some((g, slot)) = gpu
                    && let Some(id) = g.draw_id(d.start).filter(|_| d.start < d.end)
                {
                    pass.set_vertex_buffer(1, g.dst.slice(..));
                    pass.set_vertex_buffer(0, mesh.vertices.slice(..));
                    pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed_indirect(&g.args, g.args_offset(slot, id));
                    pass.set_vertex_buffer(1, self.buffer.slice(..));
                    let mut s = self.stats.get();
                    s.shadow_draw_calls += 1;
                    s.gpu_draws += 1;
                    self.stats.set(s);
                    continue;
                }
                let mut bound = false;
                let mut i = d.start;
                while i < d.end {
                    if !casts.get(i as usize).copied().unwrap_or(true) {
                        i += 1;
                        continue;
                    }
                    let start = i;
                    while i < d.end && casts.get(i as usize).copied().unwrap_or(true) {
                        i += 1;
                    }
                    if !bound {
                        pass.set_vertex_buffer(0, mesh.vertices.slice(..));
                        pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
                        bound = true;
                    }
                    pass.draw_indexed(self.indices_of(d), 0, start..i);
                    let mut s = self.stats.get();
                    s.shadow_draw_calls += 1;
                    s.shadow_instances_drawn += i - start;
                    self.stats.set(s);
                }
            }
        }
    }

    /// Draws one run of meshes over `target` (the world so far, `texture`)
    /// with a fresh depth buffer, and lays it over the world if pixelated.
    /// With ambient occlusion on, the run is `run`th of the frame (which
    /// picks its slot for the camera's settings): see [`crate::ssao`].
    // Each argument is a separate thing the run needs.
    #[allow(clippy::too_many_arguments)]
    pub fn render_run(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        target: &wgpu::TextureView,
        draws: &[MeshDraw],
        run: usize,
    ) {
        let occlusion = self
            .environment
            .and_then(|e| e.ambient_occlusion)
            .filter(|ao| ao.intensity > 0.0 && ao.radius > 0.0 && run < crate::ssao::MAX_RUNS)
            .and_then(|ao| self.run_camera(draws).map(|camera| (ao, camera)));
        let ocean =
            draws.first().is_some_and(|d| self.ocean.as_ref().is_some_and(|o| o.1 == d.run));
        let decals = draws.first().map(|d| d.run).filter(|&r| self.has_decals(r));
        let two_phase = self.occlusion_run(draws);
        if occlusion.is_none() && !ocean && decals.is_none() && !two_phase {
            let mut pass = self.begin(encoder, texture, target, false);
            self.draw_run(&mut pass, draws);
            drop(pass);
            self.finish_run(encoder, target);
            return;
        }
        let mut pass = self.begin(encoder, texture, target, true);
        self.draw_opaque(&mut pass, draws);
        drop(pass);
        if two_phase {
            // What phase one left waiting, against this frame's depth.
            self.cull_phase_two(device, queue, encoder);
            let mut pass = self.resume(encoder, target, false);
            pass.set_bind_group(0, &self.frame_bind_group, &[]);
            self.draw_culled(&mut pass, draws, 1);
            drop(pass);
        }
        // Decals over the opaque meshes, under their ambient occlusion and
        // before the ocean and transparent meshes.
        if let Some(run) = decals {
            self.draw_decals(device, encoder, target, run);
        }
        if occlusion.is_none() && !ocean {
            let mut pass = self.resume(encoder, target, true);
            self.draw_transparent(&mut pass, draws);
            drop(pass);
            self.finish_run(encoder, target);
            return;
        }
        if let Some((settings, camera)) = occlusion {
            let (depth, size, multisampled) = match (&self.pixel, &self.msaa) {
                (Some(pixel), _) => (&pixel.depth, (crate::VIEW_WIDTH, crate::VIEW_HEIGHT), false),
                (None, Some(msaa)) => (&msaa.depth, msaa.size, true),
                (None, None) => (&self.depth, self.target_size, false),
            };
            let ssao = self
                .ssao
                .get_or_insert_with(|| crate::ssao::Ssao::new(device, self.format, DEPTH_FORMAT));
            let view_projection = Mat4 { cols: camera.view_projection };
            let eye = Vec3::new(camera.eye[0], camera.eye[1], camera.eye[2]);
            let occluded = ssao.occlude(
                device,
                queue,
                encoder,
                depth,
                size,
                multisampled,
                run,
                &view_projection,
                eye,
                settings,
            );
            let mut pass = self.resume(encoder, target, !ocean);
            if occluded && let Some(ssao) = &mut self.ssao {
                ssao.apply(device, &mut pass, self.samples);
            }
            if !ocean {
                self.draw_transparent(&mut pass, draws);
                drop(pass);
                self.finish_run(encoder, target);
                return;
            }
        }
        // The ocean, after the opaque meshes and before the transparent
        // ones, from a copy of the run so far; then its depth.
        self.draw_ocean(device, queue, encoder, texture, target);
        // Seen from under the water, the whole run is filled with it after
        // its transparent meshes.
        let under = self.ocean_pass.as_ref().is_some_and(|o| o.under());
        let mut pass = self.resume(encoder, target, !under);
        if let Some(o) = &self.ocean_pass {
            o.draw_depth(&mut pass, &self.frame_bind_group, self.ocean_samples());
        }
        self.draw_transparent(&mut pass, draws);
        drop(pass);
        if under {
            self.draw_underwater(device, encoder, texture, target);
        }
        self.finish_run(encoder, target);
    }

    /// Samples a pixel the ocean is drawn with: 1 when pixelated.
    fn ocean_samples(&self) -> u32 {
        if self.pixel.is_some() { 1 } else { self.samples }
    }

    /// Queues an ocean for this frame in run `run`, seen through `view`.
    /// Returns an empty mesh to queue in the run, so it's drawn even with
    /// no meshes in it.
    pub(crate) fn set_ocean(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        ocean: crate::ocean::Ocean,
        run: u32,
        view: crate::ocean::OceanView,
    ) -> MeshId {
        self.ocean = Some((ocean, run, view));
        if let Some(marker) = self.ocean_marker {
            return marker;
        }
        let empty = MeshData {
            vertices: vec![Vertex3D::new(Vec3::ZERO, Vec3::Y, [0.0, 0.0]); 3],
            indices: vec![0, 1, 2],
            ..MeshData::default()
        };
        let marker = self.load(device, queue, &empty);
        self.ocean_marker = Some(marker);
        marker
    }

    /// The ocean's colour pass: copies the run so far (resolving it, when
    /// antialiased), then draws the water over it, reading the run's depth
    /// without writing it.
    fn draw_ocean(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        target: &wgpu::TextureView,
    ) {
        let Some((ocean, _, view)) = &self.ocean else { return };
        let samples = self.ocean_samples();
        let size = match (&self.pixel, &self.msaa) {
            (Some(_), _) => (crate::VIEW_WIDTH, crate::VIEW_HEIGHT),
            (None, Some(msaa)) => msaa.size,
            (None, None) => self.target_size,
        };
        let pass = self
            .ocean_pass
            .get_or_insert_with(|| crate::ocean::OceanPass::new(device, self.format));
        pass.prepare(device, queue, &self.frame_layout, ocean, view, samples, size);
        let Some(pass) = &self.ocean_pass else { return };
        let Some((color, depth)) = self.grab_run(encoder, texture, target, size) else { return };
        let Some(group) = pass.bind(device, samples, depth) else { return };
        let mut render = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("ocean pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: color,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth,
                depth_ops: None,
                stencil_ops: None,
            }),
            timestamp_writes: crate::timing::render("ocean pass"),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.draw_color(&mut render, &self.frame_bind_group, &group, samples);
    }

    /// Copies the run so far into the ocean's grab texture (resolving it,
    /// when antialiased), returning the run's colour target and depth.
    fn grab_run<'a>(
        &'a self,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        target: &'a wgpu::TextureView,
        size: (u32, u32),
    ) -> Option<(&'a wgpu::TextureView, &'a wgpu::TextureView)> {
        let (grab, grab_view) = self.ocean_pass.as_ref()?.grab()?;
        let extent = wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 };
        match (&self.pixel, &self.msaa) {
            (Some(pixel), _) => {
                encoder.copy_texture_to_texture(
                    pixel.color_texture.as_image_copy(),
                    grab.as_image_copy(),
                    extent,
                );
                Some((&pixel.color, &pixel.depth))
            }
            (None, Some(msaa)) => {
                // Resolving the samples into the copy.
                encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("ocean resolve"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &msaa.color,
                        depth_slice: None,
                        resolve_target: Some(grab_view),
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: crate::timing::render("ocean resolve"),
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                Some((&msaa.color, &msaa.depth))
            }
            (None, None) => {
                encoder.copy_texture_to_texture(
                    texture.as_image_copy(),
                    grab.as_image_copy(),
                    extent,
                );
                Some((target, &self.depth))
            }
        }
    }

    /// The whole run seen from under the water: copied again, then drawn
    /// over with the water's fog, caustics and shafts of light, resolving
    /// when antialiased.
    fn draw_underwater(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        target: &wgpu::TextureView,
    ) {
        let Some(pass) = &self.ocean_pass else { return };
        let samples = self.ocean_samples();
        let size = match (&self.pixel, &self.msaa) {
            (Some(_), _) => (crate::VIEW_WIDTH, crate::VIEW_HEIGHT),
            (None, Some(msaa)) => msaa.size,
            (None, None) => self.target_size,
        };
        let Some((color, depth)) = self.grab_run(encoder, texture, target, size) else { return };
        let Some(group) = pass.bind(device, samples, depth) else { return };
        let (resolve, store) = match (&self.pixel, &self.msaa) {
            (None, Some(_)) => (Some(target), wgpu::StoreOp::Discard),
            _ => (None, wgpu::StoreOp::Store),
        };
        let mut render = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("underwater pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: color,
                depth_slice: None,
                resolve_target: resolve,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: crate::timing::render("underwater pass"),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.draw_under(&mut render, &self.frame_bind_group, &group, samples);
    }

    /// The depth buffer the last run drew into (kept when
    /// [`MeshPass::keep_depth`] is set), and whether it's multisampled.
    pub fn run_depth(&self) -> (&wgpu::TextureView, bool) {
        match (&self.pixel, &self.msaa) {
            (Some(pixel), _) => (&pixel.depth, false),
            (None, Some(msaa)) => (&msaa.depth, true),
            (None, None) => (&self.depth, false),
        }
    }

    /// The view-projection and eye a run is seen through ([`MeshPass::run_camera`]).
    pub fn run_view(&self, draws: &[MeshDraw]) -> Option<(Mat4, Vec3)> {
        let Some(camera) = self.run_camera(draws) else {
            // A run with only an ocean is seen through its camera.
            let run = draws.first()?.run;
            let (_, _, view) = self.ocean.as_ref().filter(|o| o.1 == run)?;
            return Some((view.view_projection, view.eye));
        };
        let eye = Vec3::new(camera.eye[0], camera.eye[1], camera.eye[2]);
        Some((Mat4 { cols: camera.view_projection }, eye))
    }

    /// The camera a run is seen through, for ambient occlusion: its first
    /// opaque instance in view's. `None` if it has none, as then there's
    /// nothing to occlude.
    fn run_camera(&self, draws: &[MeshDraw]) -> Option<GpuCamera> {
        let i = draws
            .iter()
            .filter(|d| {
                let m = &self.materials[d.material.0].material;
                !(m.transparent || m.additive)
            })
            .flat_map(|d| d.start..d.end)
            .find(|&i| self.visible.get(i as usize).copied().unwrap_or(true))?;
        let camera = self.instances.get(i as usize)?.normal[0][3] as usize;
        self.cameras.get(camera).copied()
    }

    /// A pass over `target` (keeping what's there) with a fresh depth buffer.
    /// With antialiasing, the world so far is copied into the multisampled
    /// target first and the pass resolves back into `target` when it ends.
    /// `split` keeps the depth (and the multisampled colour, unresolved) for
    /// [`MeshPass::resume`].
    fn begin<'e>(
        &self,
        encoder: &'e mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        target: &wgpu::TextureView,
        split: bool,
    ) -> wgpu::RenderPass<'e> {
        let keep = if split { wgpu::StoreOp::Store } else { wgpu::StoreOp::Discard };
        let keep_depth = if self.keep_depth { wgpu::StoreOp::Store } else { keep };
        if let Some(pixel) = &self.pixel {
            return encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("mesh pass (pixelated)"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &pixel.color,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &pixel.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: keep_depth,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: crate::timing::render("mesh pass (pixelated)"),
                occlusion_query_set: None,
                multiview_mask: None,
            });
        }
        if let Some(msaa) = &self.msaa {
            let (width, height) = msaa.size;
            encoder.copy_texture_to_texture(
                texture.as_image_copy(),
                msaa.grab.as_image_copy(),
                wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            );
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("mesh pass (antialiased)"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &msaa.color,
                    depth_slice: None,
                    resolve_target: (!split).then_some(target),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: keep,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &msaa.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: keep_depth,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: crate::timing::render("mesh pass (antialiased)"),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.blit_pipeline);
            pass.set_bind_group(0, &msaa.grab_bind_group, &[]);
            pass.draw(0..3, 0..1);
            return pass;
        }
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("mesh pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: keep_depth,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: crate::timing::render("mesh pass"),
            occlusion_query_set: None,
            multiview_mask: None,
        })
    }

    /// The second half of a pass [`MeshPass::begin`] split: the same
    /// targets, kept as they were; with antialiasing it resolves into
    /// `target` when it ends.
    fn resume<'e>(
        &self,
        encoder: &'e mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        last: bool,
    ) -> wgpu::RenderPass<'e> {
        let (color, resolve, depth, store) = match (&self.pixel, &self.msaa) {
            (Some(pixel), _) => (&pixel.color, None, &pixel.depth, wgpu::StoreOp::Store),
            // Not the last: kept unresolved, for the ocean to carry on.
            (None, Some(msaa)) if !last => (&msaa.color, None, &msaa.depth, wgpu::StoreOp::Store),
            (None, Some(msaa)) => (&msaa.color, Some(target), &msaa.depth, wgpu::StoreOp::Discard),
            (None, None) => (target, None, &self.depth, wgpu::StoreOp::Store),
        };
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("mesh pass, after ambient occlusion"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: color,
                depth_slice: None,
                resolve_target: resolve,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: if self.keep_depth || !last {
                        wgpu::StoreOp::Store
                    } else {
                        wgpu::StoreOp::Discard
                    },
                }),
                stencil_ops: None,
            }),
            timestamp_writes: crate::timing::render("mesh pass, after ambient occlusion"),
            occlusion_query_set: None,
            multiview_mask: None,
        })
    }

    /// Draws one run: its opaque draws in order, then its transparent
    /// instances from the furthest to the nearest.
    fn draw_run(&self, pass: &mut wgpu::RenderPass, draws: &[MeshDraw]) {
        self.draw_opaque(pass, draws);
        self.draw_transparent(pass, draws);
    }

    fn is_transparent(&self, d: &MeshDraw) -> bool {
        let m = &self.materials[d.material.0].material;
        m.transparent || m.additive
    }

    fn is_visible(&self, i: u32) -> bool {
        self.visible.get(i as usize).copied().unwrap_or(true)
    }

    /// Each unbroken stretch of a draw's instances in view, one draw each.
    fn draw_in_view(&self, pass: &mut wgpu::RenderPass, d: &MeshDraw) {
        let mut i = d.start;
        while i < d.end {
            if !self.is_visible(i) {
                i += 1;
                continue;
            }
            let start = i;
            while i < d.end && self.is_visible(i) {
                i += 1;
            }
            self.draw(pass, d, start..i);
        }
    }

    /// A run's opaque draws, in order.
    fn draw_opaque(&self, pass: &mut wgpu::RenderPass, draws: &[MeshDraw]) {
        pass.set_bind_group(0, &self.frame_bind_group, &[]);
        pass.set_vertex_buffer(1, self.buffer.slice(..));
        for d in self.draw_culled(pass, draws, 0) {
            self.draw_in_view(pass, d);
        }
    }

    /// A run's transparent instances from the furthest to the nearest, then
    /// its additive ones.
    fn draw_transparent(&self, pass: &mut wgpu::RenderPass, draws: &[MeshDraw]) {
        pass.set_bind_group(0, &self.frame_bind_group, &[]);
        pass.set_vertex_buffer(1, self.buffer.slice(..));
        // Additive draws don't care what order they're in: like opaque ones
        // they go as unbroken stretches of instances in view, after the
        // sorted ones.
        let additive = |d: &MeshDraw| self.materials[d.material.0].material.additive;
        let mut back_to_front: Vec<(f32, MeshDraw, u32)> = draws
            .iter()
            .filter(|d| self.is_transparent(d) && !additive(d))
            .flat_map(|d| (d.start..d.end).map(move |i| (*d, i)))
            .filter(|&(_, i)| self.is_visible(i))
            .map(|(d, i)| (self.distance(i), d, i))
            .collect();
        back_to_front.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (_, d, i) in back_to_front {
            self.draw(pass, &d, i..i + 1);
        }
        for d in draws.iter().filter(|d| additive(d)) {
            self.draw_in_view(pass, d);
        }
    }

    /// How far instance `i` is from the camera that sees it, squared.
    fn distance(&self, i: u32) -> f32 {
        let instance = &self.instances[i as usize];
        let camera = self.cameras.get(instance.normal[0][3] as usize).copied().unwrap_or_default();
        let at = instance.model[3];
        let d = [at[0] - camera.eye[0], at[1] - camera.eye[1], at[2] - camera.eye[2]];
        d[0] * d[0] + d[1] * d[1] + d[2] * d[2]
    }

    fn draw(&self, pass: &mut wgpu::RenderPass, d: &MeshDraw, instances: std::ops::Range<u32>) {
        let (mesh, material) = (&self.meshes[d.mesh.0], &self.materials[d.material.0]);
        pass.set_bind_group(1, &material.bind_group, &[]);
        pass.set_vertex_buffer(0, mesh.vertices.slice(..));
        pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
        let mut s = self.stats.get();
        if is_cutout(&material.material) {
            // Its shading only draws where its prepass left the depth.
            let double = usize::from(material.material.double_sided);
            pass.set_pipeline(&self.prepass_pipelines[double]);
            pass.draw_indexed(self.indices_of(d), 0, instances.clone());
            s.draw_calls += 1;
        }
        pass.set_pipeline(&self.pipelines[pipeline_index(&material.material)]);
        s.draw_calls += 1;
        s.instances_drawn += instances.end - instances.start;
        self.stats.set(s);
        pass.draw_indexed(self.indices_of(d), 0, instances);
    }

    /// Whether instance `i` is in its camera's view.
    pub(crate) fn visible_at(&self, i: u32) -> bool {
        self.is_visible(i)
    }

    /// How many instances are queued this frame.
    pub fn instance_count(&self) -> usize {
        self.instances.len()
    }

    /// What a draw sorts by so like draws sit together: its pipeline, then
    /// its material.
    pub(crate) fn draw_key(&self, d: &MeshDraw) -> (usize, usize) {
        let m = self.materials.get(d.material.0).map_or(0, |m| pipeline_index(&m.material));
        (m, d.material.0)
    }

    /// Puts the queued instances in `order` (new position to old index).
    /// Instances no draw names are kept after them.
    pub(crate) fn reorder(&mut self, order: &[u32]) {
        let n = self.instances.len();
        if order.len() == n && order.iter().enumerate().all(|(i, &o)| i as u32 == o) {
            return;
        }
        let mut used = vec![false; n];
        let mut full: Vec<u32> = Vec::with_capacity(n);
        for &o in order {
            if let Some(u) = used.get_mut(o as usize)
                && !*u
            {
                *u = true;
                full.push(o);
            }
        }
        full.extend((0..n as u32).filter(|&o| !used[o as usize]));
        let lit = self.instance_lights.len() == n;
        let seen = self.visible.len() == n;
        self.instances = full.iter().map(|&o| self.instances[o as usize]).collect();
        if lit {
            self.instance_lights = full.iter().map(|&o| self.instance_lights[o as usize]).collect();
        }
        if seen {
            self.visible = full.iter().map(|&o| self.visible[o as usize]).collect();
        }
        if self.spheres.len() == n {
            self.spheres = full.iter().map(|&o| self.spheres[o as usize]).collect();
        }
        if self.boxes.len() == n {
            self.boxes = full.iter().map(|&o| self.boxes[o as usize]).collect();
        }
    }

    /// What was drawn since the last call.
    pub fn take_stats(&self) -> DrawStats {
        self.stats.take()
    }

    /// The indices a draw covers: its submesh's.
    fn indices_of(&self, d: &MeshDraw) -> std::ops::Range<u32> {
        let mesh = &self.meshes[d.mesh.0];
        mesh.submeshes.get(d.submesh as usize).cloned().unwrap_or(0..0)
    }

    /// How many submeshes a mesh has: at least 1.
    /// A mesh's bounding sphere (centre and radius, in its own space).
    pub fn bounds(&self, mesh: MeshId) -> Option<(Vec3, f32)> {
        self.meshes.get(mesh.0).map(|m| m.bounds)
    }

    pub fn submesh_count(&self, mesh: MeshId) -> usize {
        self.meshes.get(mesh.0).map_or(0, |m| m.submeshes.len())
    }

    pub fn clear(&mut self) {
        self.sky = None;
        self.ocean = None;
        self.instances.clear();
        self.visible.clear();
        self.spheres.clear();
        self.boxes.clear();
        self.joint_data.clear();
        self.sways.clear();
        self.instance_lights.clear();
        self.cameras.clear();
        self.lights.clear();
        self.spot_shadows.clear();
        self.decals.clear();
        self.decal_batches.clear();
    }
}

/// The frame's joint matrices, read by vertex shaders.
fn storage_entry(binding: u32, visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry { visibility, ..joints_entry(binding) }
}

fn joints_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn filterable_entry(
    binding: u32,
    dimension: wgpu::TextureViewDimension,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: dimension,
            multisampled: false,
        },
        count: None,
    }
}

fn uniform_entry(binding: u32, visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn upload(device: &wgpu::Device, queue: &wgpu::Queue, data: &MeshData) -> GpuMesh {
    let bounds = bounding_sphere(&data.vertices);
    let (_, extent) = bounding_box(&data.vertices);
    let tangents = data.tangents();
    let vertices: Vec<GpuVertex> = data
        .vertices
        .iter()
        .zip(tangents)
        .enumerate()
        .map(|(i, (v, tangent))| {
            let (joints, weights) = data.skin.get(i).copied().unwrap_or(([0; 4], [0.0; 4]));
            GpuVertex {
                position: v.position.to_array(),
                normal: v.normal.to_array(),
                uv: v.uv,
                tangent,
                color: v.color.to_linear(),
                joints,
                weights,
            }
        })
        .collect();
    // Buffers can't be empty; a mesh with nothing in it draws nothing.
    let make = |label, bytes: &[u8], usage| {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: (bytes.len() as u64).max(16).next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT),
            usage: usage | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let padded = bytes.len().next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT as usize);
        if padded == bytes.len() {
            queue.write_buffer(&buffer, 0, bytes);
        } else {
            let mut copy = bytes.to_vec();
            copy.resize(padded, 0);
            queue.write_buffer(&buffer, 0, &copy);
        }
        buffer
    };
    GpuMesh {
        vertices: make(
            "mesh vertices",
            bytemuck::cast_slice(&vertices),
            wgpu::BufferUsages::VERTEX,
        ),
        indices: make(
            "mesh indices",
            bytemuck::cast_slice(&data.indices),
            wgpu::BufferUsages::INDEX,
        ),
        bounds,
        extent,
        submeshes: {
            let count = data.indices.len() as u32;
            let parts: Vec<_> =
                data.submeshes.iter().map(|r| r.start.min(count)..r.end.min(count)).collect();
            if parts.is_empty() { std::iter::once(0..count).collect() } else { parts }
        },
    }
}

fn create_depth(device: &wgpu::Device, (width, height): (u32, u32)) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("mesh depth"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            // Read by ambient occlusion.
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

fn create_sky_pipeline(
    device: &wgpu::Device,
    frame_layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("sky shader"),
        source: wgpu::ShaderSource::Wgsl(mesh_shader().into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("sky layout"),
        bind_group_layouts: &[Some(frame_layout)],
        ..Default::default()
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("sky pipeline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_sky"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_sky"),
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

fn create_capture_sky_pipeline(
    device: &wgpu::Device,
    frame_layout: &wgpu::BindGroupLayout,
    material_layout: &wgpu::BindGroupLayout,
    capture_layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("reflection probe sky shader"),
        source: wgpu::ShaderSource::Wgsl(mesh_shader().into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("reflection probe sky layout"),
        bind_group_layouts: &[Some(frame_layout), Some(material_layout), Some(capture_layout)],
        ..Default::default()
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("reflection probe sky pipeline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_capture_sky"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_capture_sky"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// A four-float instance attribute at `offset` in [`MeshInstance`].
fn instance_attribute(location: u32, offset: u64) -> wgpu::VertexAttribute {
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset,
        shader_location: location,
    }
}

/// The `MESH` shader with the wind code it calls.
pub(crate) fn mesh_shader() -> String {
    format!("{}{}", crate::shaders::MESH, crate::shaders::WIND)
}

/// The mesh shader without its alpha test, for opaque meshes: a shader
/// that may discard stops the GPU skipping pixels hidden behind others
/// (Apple's and other tiled GPUs' hidden surface removal, everyone's early
/// depth test), whether or not its material ever does.
fn solid_mesh_shader() -> String {
    let shader = mesh_shader();
    let (Some(begin), Some(end)) = (shader.find("// CLIP BEGIN"), shader.find("// CLIP END"))
    else {
        return shader;
    };
    format!("{}{}", &shader[..begin], &shader[end..])
}

/// Which of the mesh shaders' forms a pipeline draws with.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Variant {
    /// The full shader, alpha test and all (transparent meshes, captures).
    Clipping,
    /// No alpha test: opaque meshes.
    Solid,
    /// A cut-out shaded where its prepass left the depth: no alpha test,
    /// equal depth, no depth writes.
    CutoutShade,
    /// A cut-out's depth prepass: the alpha test alone, no colour.
    CutoutDepth,
}

/// The shadow casters' pipeline; with `material` (its layout), cut-outs':
/// their alpha tested, the rest depth alone.
fn create_shadow_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    material: Option<&wgpu::BindGroupLayout>,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("shadow caster shader"),
        source: wgpu::ShaderSource::Wgsl(
            format!("{}{}", crate::shaders::SHADOW_CASTER, crate::shaders::WIND).into(),
        ),
    });
    // Only the fields the caster reads, at their real offsets; a cut-out's
    // also its texture coordinates and tint, for its alpha.
    let attribute = |format, offset: usize, shader_location| wgpu::VertexAttribute {
        format,
        offset: offset as u64,
        shader_location,
    };
    use wgpu::VertexFormat as F;
    let mut vertex = vec![
        attribute(F::Float32x3, std::mem::offset_of!(GpuVertex, position), 0),
        // Vertex colours: a plant's painted sway mask.
        attribute(F::Float32x4, std::mem::offset_of!(GpuVertex, color), 4),
        attribute(F::Uint16x4, std::mem::offset_of!(GpuVertex, joints), 13),
        attribute(F::Float32x4, std::mem::offset_of!(GpuVertex, weights), 14),
    ];
    let normal = std::mem::offset_of!(MeshInstance, normal) as u64;
    let mut instance = vec![
        instance_attribute(5, 0),
        instance_attribute(6, 16),
        instance_attribute(7, 32),
        instance_attribute(8, 48),
        instance_attribute(9, normal),
        instance_attribute(10, normal + 16),
        instance_attribute(15, std::mem::offset_of!(MeshInstance, skin) as u64),
    ];
    if material.is_some() {
        vertex.push(attribute(F::Float32x2, std::mem::offset_of!(GpuVertex, uv), 2));
        instance.push(instance_attribute(12, std::mem::offset_of!(MeshInstance, color) as u64));
    }
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("shadow caster layout"),
        bind_group_layouts: &[Some(layout), material],
        ..Default::default()
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(if material.is_some() {
            "shadow caster pipeline (cut-out)"
        } else {
            "shadow caster pipeline"
        }),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some(if material.is_some() { "vs_clip" } else { "vs_main" }),
            compilation_options: Default::default(),
            buffers: &[
                Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<GpuVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &vertex,
                }),
                Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<MeshInstance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &instance,
                }),
            ],
        },
        fragment: material.map(|_| wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_clip"),
            compilation_options: Default::default(),
            targets: &[],
        }),
        // Both faces cast, so thin and open meshes still throw shadows.
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: Default::default(),
            bias: wgpu::DepthBiasState { constant: 2, slope_scale: 2.0, clamp: 0.0 },
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn create_pipelines(
    device: &wgpu::Device,
    frame_layout: &wgpu::BindGroupLayout,
    material_layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
    samples: u32,
) -> [wgpu::RenderPipeline; PIPELINES] {
    std::array::from_fn(|i| {
        let (double_sided, transparent, additive) = (i & 1 != 0, i & 2 != 0, i & 4 != 0);
        let variant = if i >= 8 {
            Variant::CutoutShade
        } else if transparent {
            Variant::Clipping
        } else {
            Variant::Solid
        };
        create_pipeline(
            device,
            frame_layout,
            material_layout,
            format,
            double_sided,
            transparent && i < 8,
            additive && i < 8,
            samples,
            None,
            variant,
        )
    })
}

fn create_prepass_pipelines(
    device: &wgpu::Device,
    frame_layout: &wgpu::BindGroupLayout,
    material_layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
    samples: u32,
) -> [wgpu::RenderPipeline; 2] {
    [false, true].map(|double_sided| {
        create_pipeline(
            device,
            frame_layout,
            material_layout,
            format,
            double_sided,
            false,
            false,
            samples,
            None,
            Variant::CutoutDepth,
        )
    })
}

/// Lays the pixelated meshes (premultiplied by their alpha) over the world,
/// each texel a block of screen pixels.
fn create_composite_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("pixel mesh composite shader"),
        source: wgpu::ShaderSource::Wgsl(crate::shaders::PIXEL_COMPOSITE.into()),
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("pixel mesh composite layout"),
        bind_group_layouts: &[Some(layout)],
        ..Default::default()
    });
    let premultiplied = wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("pixel mesh composite pipeline"),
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
                blend: Some(wgpu::BlendState { color: premultiplied, alpha: premultiplied }),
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

/// Copies the world into every sample of the multisampled target, before
/// the meshes.
fn create_blit_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
    samples: u32,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("mesh msaa blit shader"),
        source: wgpu::ShaderSource::Wgsl(crate::shaders::MSAA_BLIT.into()),
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("mesh msaa blit layout"),
        bind_group_layouts: &[Some(layout)],
        ..Default::default()
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("mesh msaa blit pipeline"),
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
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: wgpu::MultisampleState { count: samples, ..Default::default() },
        multiview_mask: None,
        cache: None,
    })
}

// Every argument picks a separate part of the pipeline; a struct for them
// would just restate them.
#[allow(clippy::too_many_arguments)]
fn create_pipeline(
    device: &wgpu::Device,
    frame_layout: &wgpu::BindGroupLayout,
    material_layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
    double_sided: bool,
    transparent: bool,
    additive: bool,
    samples: u32,
    capture_layout: Option<&wgpu::BindGroupLayout>,
    variant: Variant,
) -> wgpu::RenderPipeline {
    let add = wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::SrcAlpha,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    };
    let blend = if additive {
        Some(wgpu::BlendState { color: add, alpha: wgpu::BlendComponent::OVER })
    } else {
        transparent.then_some(wgpu::BlendState::ALPHA_BLENDING)
    };
    // Cut-outs' prepass and shading share one module, so both place their
    // vertices with the same compiled code.
    let source = match variant {
        Variant::Clipping => mesh_shader(),
        _ => solid_mesh_shader(),
    };
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("mesh shader"),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("mesh layout"),
        bind_group_layouts: &[Some(frame_layout), Some(material_layout), capture_layout],
        ..Default::default()
    });
    const VERTEX: [wgpu::VertexAttribute; 7] = wgpu::vertex_attr_array![
        0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Float32x4, 4 => Float32x4,
        13 => Uint16x4, 14 => Float32x4
    ];
    const INSTANCE: [wgpu::VertexAttribute; 9] = wgpu::vertex_attr_array![
        5 => Float32x4, 6 => Float32x4, 7 => Float32x4, 8 => Float32x4,
        9 => Float32x4, 10 => Float32x4, 11 => Float32x4, 12 => Float32x4, 15 => Float32x4
    ];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("mesh pipeline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some(if capture_layout.is_some() { "vs_capture" } else { "vs_main" }),
            compilation_options: Default::default(),
            buffers: &[
                Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<GpuVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &VERTEX,
                }),
                Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<MeshInstance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &INSTANCE,
                }),
            ],
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some(if variant == Variant::CutoutDepth { "fs_clip" } else { "fs_main" }),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend,
                write_mask: if variant == Variant::CutoutDepth {
                    wgpu::ColorWrites::empty()
                } else {
                    wgpu::ColorWrites::ALL
                },
            })],
        }),
        primitive: wgpu::PrimitiveState {
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: (!double_sided).then_some(wgpu::Face::Back),
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            // Transparent surfaces are tested against what's in front but
            // don't hide what's drawn after them. A cut-out's shading
            // finds its depth already written by its prepass.
            depth_write_enabled: Some(!transparent && variant != Variant::CutoutShade),
            depth_compare: Some(if variant == Variant::CutoutShade {
                wgpu::CompareFunction::Equal
            } else {
                wgpu::CompareFunction::Less
            }),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: wgpu::MultisampleState { count: samples, ..Default::default() },
        multiview_mask: None,
        cache: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clusters_list_the_lights_that_reach_them() {
        let camera = crate::Camera3D {
            eye: Vec3::ZERO,
            target: Vec3::new(0.0, 0.0, -1.0),
            ..Default::default()
        };
        let vp = camera.view_projection(16.0 / 9.0);
        let light = |x: f32, z: f32, range: f32| GpuLight {
            position: [x, 0.0, z, range],
            color: [1.0; 4],
            ..GpuLight::default()
        };
        // Ahead in the middle, far to the left, and behind the camera.
        let lights = [light(0.0, -10.0, 1.0), light(-30.0, -20.0, 2.0), light(0.0, 10.0, 1.0)];
        let (grid, indices, forward) = build_clusters(&lights, &vp, Vec3::ZERO);
        assert!((forward - Vec3::new(0.0, 0.0, -1.0)).length() < 1e-4);
        let at = |x: usize, y: usize, depth: f32| {
            let [first, count] = grid[(cluster_slice(depth) * CLUSTERS_Y + y) * CLUSTERS_X + x];
            indices[first as usize..(first + count) as usize].to_vec()
        };
        assert_eq!(at(8, 4, 10.0), [0], "the middle one, at its depth");
        assert!(at(8, 4, 3.0).is_empty(), "not nearer than it reaches");
        assert!(at(0, 4, 20.0).contains(&1), "the left one, at the left edge");
        assert!(!indices.contains(&2), "behind the camera: nowhere");
    }

    #[test]
    fn objects_get_their_nearest_brightest_lights() {
        let light = |x: f32, range: f32, power: f32| GpuLight {
            position: [x, 0.0, 0.0, range],
            color: [power, power, power, 1.0],
            ..GpuLight::default()
        };
        // Twenty lights along x, each reaching 3 units; one far bright one
        // that doesn't reach.
        let mut lights: Vec<GpuLight> = (0..20).map(|i| light(i as f32 * 2.0, 3.0, 1.0)).collect();
        lights.push(light(500.0, 3.0, 100.0));
        let unpack = |p: [u32; 4]| -> Vec<u32> {
            (0..LIGHTS_PER_OBJECT)
                .map(|k| (p[k / 2] >> (16 * (k % 2))) & 0xFFFF)
                .filter(|&i| i > 0)
                .map(|i| i - 1)
                .collect()
        };
        let near = unpack(pick_lights(&lights, Vec3::new(10.0, 0.0, 0.0), 0.5));
        // Within reach: lights at 8, 10 and 12 (and 6, 14 at the edge).
        assert_eq!(near[0], 5, "the nearest first: {near:?}");
        assert!(near.iter().all(|&i| (3..=7).contains(&i)), "{near:?}");
        // A big object can't take more than eight.
        let big = unpack(pick_lights(&lights, Vec3::new(20.0, 0.0, 0.0), 30.0));
        assert_eq!(big.len(), LIGHTS_PER_OBJECT);
        assert!(!big.contains(&20), "the far one never reaches");
        assert!(unpack(pick_lights(&lights, Vec3::new(0.0, 99.0, 0.0), 1.0)).is_empty());
    }

    #[test]
    fn simplified_meshes_keep_their_shape_with_fewer_corners() {
        let sphere = MeshData::sphere(0.5, 48, 24);
        let low = sphere.simplified(0.25);
        let (tris, low_tris) = (sphere.indices.len() / 3, low.indices.len() / 3);
        assert!(low_tris * 4 <= tris + 8, "{low_tris} of {tris}");
        assert!(low_tris >= tris / 8, "still a closed-ish shape: {low_tris}");
        // Every corner stays on the surface (corners only move onto others).
        for v in &low.vertices {
            let r = v.position.length();
            assert!((0.49..=0.51).contains(&r), "{r}");
        }
        faces_outward(&low);
        // Full detail is the mesh itself; a cube's hard edges stay hard.
        assert_eq!(sphere.simplified(1.0), sphere);
        let cube = MeshData::cube(1.0).simplified(0.3);
        assert_eq!(cube.indices.len(), 36);
        for v in &cube.vertices {
            let n = v.normal;
            assert!((n.x.abs().max(n.y.abs()).max(n.z.abs()) - 1.0).abs() < 1e-4, "{n:?}");
        }
    }

    #[test]
    fn flat_shaded_meshes_simplify_and_stay_flat() {
        // A faceted sphere: a copy of each corner per face, as Synty's are.
        let smooth = MeshData::sphere(1.0, 32, 16);
        let mut flat = MeshData::default();
        for t in smooth.indices.chunks(3) {
            let [a, b, c] = [0, 1, 2].map(|i| smooth.vertices[t[i] as usize]);
            let n = (b.position - a.position).cross(c.position - a.position).normalize();
            let start = flat.vertices.len() as u32;
            for v in [a, b, c] {
                flat.vertices.push(Vertex3D { normal: n, uv: [0.5, 0.5], ..v });
            }
            flat.indices.extend([start, start + 1, start + 2]);
        }
        let low = flat.simplified(0.3);
        let (tris, low_tris) = (flat.indices.len() / 3, low.indices.len() / 3);
        assert!(low_tris * 10 <= tris * 3 + 8, "{low_tris} of {tris}");
        assert!(low_tris >= tris / 10);
        faces_outward(&low);
        for t in low.indices.chunks(3) {
            let [a, b, c] = [0, 1, 2].map(|i| low.vertices[t[i] as usize]);
            let n = (b.position - a.position).cross(c.position - a.position).normalize();
            for v in [a, b, c] {
                assert!(v.normal.dot(n) > 0.999, "flat normals");
            }
        }
    }

    #[test]
    fn simplifying_keeps_parts_and_seams() {
        // Two halves of a sphere in different parts: the cut stays put.
        let mut sphere = MeshData::sphere(1.0, 32, 16);
        let half = (sphere.indices.len() / 6) * 3;
        sphere.submeshes = vec![0..half as u32, half as u32..sphere.indices.len() as u32];
        let low = sphere.simplified(0.3);
        assert_eq!(low.submeshes.len(), 2);
        assert!(low.submeshes.iter().all(|r| r.end > r.start));
        assert!(low.indices.len() * 10 <= sphere.indices.len() * 4);
    }

    /// Every triangle's corners go counter-clockwise seen from the side its
    /// normals face, or culling would hide the front.
    fn faces_outward(mesh: &MeshData) {
        for tri in mesh.indices.chunks(3) {
            let [a, b, c] = [0, 1, 2].map(|i| mesh.vertices[tri[i] as usize]);
            let facing = (b.position - a.position).cross(c.position - a.position);
            let normal = a.normal + b.normal + c.normal;
            assert!(facing.dot(normal) > 0.0, "triangle {tri:?} is wound backwards");
        }
    }

    #[test]
    fn primitives_are_wound_counter_clockwise_from_outside() {
        let cube = MeshData::cube(2.0);
        assert_eq!((cube.vertices.len(), cube.indices.len()), (24, 36));
        faces_outward(&cube);
        faces_outward(&MeshData::plane(3.0, 2.0));
        let sphere = MeshData::sphere(1.5, 12, 8);
        faces_outward(&sphere);
        assert!(sphere.vertices.iter().all(|v| (v.position.length() - 1.5).abs() < 1e-5));
    }

    #[test]
    fn a_cube_spans_its_size() {
        let cube = MeshData::cube(2.0);
        let max = cube.vertices.iter().map(|v| v.position.x.max(v.position.y).max(v.position.z));
        assert!(max.fold(f32::MIN, f32::max) == 1.0);
    }

    #[test]
    fn tangents_follow_u_and_stay_at_right_angles_to_the_normal() {
        // The floor: u runs along +x.
        let plane = MeshData::plane(2.0, 2.0);
        for t in plane.tangents() {
            assert!((Vec3::new(t[0], t[1], t[2]) - Vec3::X).length() < 1e-5, "{t:?}");
            assert_eq!(t[3].abs(), 1.0);
        }
        let sphere = MeshData::sphere(1.0, 16, 8);
        for (v, t) in sphere.vertices.iter().zip(sphere.tangents()) {
            let t = Vec3::new(t[0], t[1], t[2]);
            assert!((t.length() - 1.0).abs() < 1e-3);
            assert!(t.dot(v.normal).abs() < 1e-3);
        }
    }

    #[test]
    fn a_point_lights_six_faces_cover_every_direction() {
        let at = Vec3::new(1.0, 2.0, 3.0);
        let (faces, _) = point_shadow_views(at, 10.0);
        // Points just inside each face's middle land in that face's view.
        let dirs = [Vec3::X, -Vec3::X, Vec3::Y, -Vec3::Y, Vec3::Z, -Vec3::Z];
        for (face, dir) in faces.iter().zip(dirs) {
            let p = face.transform_point(at + dir * 5.0 + Vec3::new(0.3, 0.2, 0.1));
            assert!(p.x.abs() < 1.0 && p.y.abs() < 1.0 && (0.0..1.0).contains(&p.z), "{p:?}");
        }
        // A corner direction (the hardest) is still inside its major face.
        let corner = at + Vec3::new(4.0, 3.9, -3.8);
        let p = faces[0].transform_point(corner);
        assert!(p.x.abs() <= 1.0 && p.y.abs() <= 1.0, "{p:?}");
    }

    #[test]
    fn cube_views_meet_edge_to_edge_round_their_centre() {
        let at = Vec3::new(1.0, 2.0, 3.0);
        let views = cube_views(at, 0.05, 100.0);
        // Each face's middle is straight ahead of that face, and a point
        // on the edge between +x and +y is on the edge of both.
        let dirs = [Vec3::X, -Vec3::X, Vec3::Y, -Vec3::Y, Vec3::Z, -Vec3::Z];
        for (view, dir) in views.iter().zip(dirs) {
            let p = view.transform_point(at + dir * 2.0);
            assert!(p.x.abs() < 1e-5 && p.y.abs() < 1e-5, "{p:?}");
        }
        let edge = at + Vec3::new(1.0, 1.0, 0.0);
        for face in [0, 2] {
            let p = views[face].transform_point(edge);
            assert!((p.x.abs().max(p.y.abs()) - 1.0).abs() < 1e-4, "{p:?}");
        }
    }

    #[test]
    fn cascades_split_the_distance_nearest_smallest() {
        let splits = cascade_splits(0.1, 50.0, 4);
        assert_eq!(splits.len(), 4);
        assert!((splits[3] - 50.0).abs() < 1e-3, "the last reaches the distance");
        let widths: Vec<f32> = std::iter::once(0.1)
            .chain(splits.iter().copied())
            .collect::<Vec<_>>()
            .windows(2)
            .map(|w| w[1] - w[0])
            .collect();
        assert!(widths.windows(2).all(|w| w[0] < w[1]), "{widths:?}");
    }

    #[test]
    fn each_cascade_sees_its_slice_of_the_camera_view() {
        let camera = crate::Camera3D::default();
        let sun = Sun::default();
        let views = shadow_views(&camera, &sun);
        assert_eq!(views.len(), 4);
        let mut from = camera.near;
        for view in &views {
            for corner in slice_corners(&camera, from, view.split) {
                let p = view.view_projection.transform_point(corner);
                assert!(p.x.abs() <= 1.0 && p.y.abs() <= 1.0, "{p:?}");
                assert!((0.0..=1.0).contains(&p.z), "{p:?}");
            }
            from = view.split;
        }
        // Nearer cascades have finer texels.
        assert!(views.windows(2).all(|w| w[0].texel < w[1].texel));
    }

    #[test]
    fn spheres_are_culled_only_when_wholly_out_of_view() {
        let camera = crate::Camera3D {
            eye: Vec3::new(0.0, 0.0, 5.0),
            target: Vec3::ZERO,
            ..Default::default()
        };
        let vp = camera.view_projection(crate::VIEW_ASPECT);
        assert!(sphere_in_view(&vp, Vec3::ZERO, 0.5), "straight ahead");
        assert!(!sphere_in_view(&vp, Vec3::new(0.0, 0.0, 10.0), 0.5), "behind");
        assert!(!sphere_in_view(&vp, Vec3::new(50.0, 0.0, 0.0), 0.5), "far off to the side");
        assert!(sphere_in_view(&vp, Vec3::new(50.0, 0.0, 0.0), 60.0), "big enough to reach in");
        assert!(!sphere_in_view(&vp, Vec3::new(0.0, 0.0, -1000.0), 1.0), "past the far plane");
        let cube = MeshData::cube(2.0);
        let (centre, radius) = bounding_sphere(&cube.vertices);
        assert!(centre.length() < 1e-6 && (radius - 3f32.sqrt()).abs() < 1e-5);
    }

    #[test]
    fn opaque_and_double_sided_and_transparent_pick_different_pipelines() {
        let opaque = MeshMaterial::default();
        let both = MeshMaterial { double_sided: true, transparent: true, ..opaque };
        assert_eq!(pipeline_index(&opaque), 0);
        assert_eq!(pipeline_index(&both), 3);
        let leaves = MeshMaterial { alpha_clip: 0.5, double_sided: true, ..opaque };
        assert_eq!(pipeline_index(&leaves), 9);
        // A transparent material keeps its alpha test in its own shader.
        let glass = MeshMaterial { transparent: true, ..leaves };
        assert_eq!(pipeline_index(&glass), 3);
        assert!(pipeline_index(&leaves) < PIPELINES);
    }

    /// The size naga lays a WGSL struct out at in `source`.
    fn wgsl_size(source: &str, name: &str) -> u32 {
        use wgpu::naga;
        let module = naga::front::wgsl::parse_str(source).expect("the shader parses");
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator.validate(&module).expect("the shader is valid");
        let (_, ty) = module
            .types
            .iter()
            .find(|(_, t)| t.name.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("no struct {name}"));
        match ty.inner {
            naga::TypeInner::Struct { span, .. } => span,
            _ => panic!("{name} isn't a struct"),
        }
    }

    #[test]
    fn solid_meshes_draw_with_a_shader_that_never_discards() {
        let full = mesh_shader();
        let solid = solid_mesh_shader();
        let fs_main = |s: &str| {
            let at = s.find("fn fs_main").expect("fs_main");
            s[at..].split("\n}\n").next().unwrap_or_default().to_owned()
        };
        assert!(fs_main(&full).contains("discard"));
        assert!(!fs_main(&solid).contains("discard"));
        // Its cut-outs' depth prepass keeps the alpha test.
        assert!(solid.contains("fn fs_clip"));
        wgsl_size(&solid, "Material");
    }

    #[test]
    fn a_rotated_box_reaches_as_far_as_its_corners() {
        let extent = Vec3::new(1.0, 4.0, 1.0);
        let still = world_extent(&Mat4::IDENTITY, extent);
        assert!((still - extent).length() < 1e-6);
        // A tall box tipped 90 degrees about z lies along x.
        let tipped = Mat4::rotation_z(std::f32::consts::FRAC_PI_2);
        let e = world_extent(&tipped, extent);
        assert!((e - Vec3::new(4.0, 1.0, 1.0)).length() < 1e-5, "{e:?}");
        // Half-way round, its box grows to hold the corners.
        let e = world_extent(&Mat4::rotation_z(std::f32::consts::FRAC_PI_4), extent);
        let reach = (1.0 + 4.0) * std::f32::consts::FRAC_1_SQRT_2;
        assert!((e.x - reach).abs() < 1e-5 && (e.y - reach).abs() < 1e-5);
    }

    #[test]
    fn uniforms_match_their_wgsl_structs() {
        let mesh = mesh_shader();
        assert_eq!(wgsl_size(&mesh, "Frame") as usize, std::mem::size_of::<FrameUniform>());
        assert_eq!(wgsl_size(&mesh, "Wind") as usize, std::mem::size_of::<WindUniform>());
        let shadow = format!("{}{}", crate::shaders::SHADOW_CASTER, crate::shaders::WIND);
        assert_eq!(wgsl_size(&shadow, "Wind") as usize, std::mem::size_of::<WindUniform>());
        assert_eq!(wgsl_size(&mesh, "Sway") as usize, std::mem::size_of::<GpuSway>());
        assert_eq!(wgsl_size(&shadow, "Sway") as usize, std::mem::size_of::<GpuSway>());
        assert!(wgsl_size(&shadow, "Material") <= wgsl_size(&mesh, "Material"));
        let view = wgsl_size(&shadow, "CasterView") as usize;
        assert_eq!(view, std::mem::size_of::<ShadowCasterView>());
    }

    #[test]
    fn a_sway_packs_its_mask_and_phase_together() {
        let sway = |mask, phase| Sway { mask, phase, ..Sway::default() };
        let packed = |s: Sway| GpuSway::new(&s).motion[3];
        assert_eq!(packed(sway(SwayMask::Auto, 0.25)), 0.25);
        assert_eq!(packed(sway(SwayMask::VertexColor(2), 0.5)), 3.5);
        assert_eq!(packed(sway(SwayMask::VertexColor(9), 0.0)), 4.0, "alpha at most");
        assert_eq!(packed(sway(SwayMask::Rigid, 1.75)), 5.75, "a phase wraps round");
        let g = GpuSway::new(&Sway {
            pivot: Vec3::new(1.0, 2.0, 3.0),
            height: 0.0,
            stiffness: 3.0,
            bend: -1.0,
            ..Sway::default()
        });
        assert_eq!(g.pivot, [1.0, 2.0, 3.0, 1e-3], "never zero tall");
        assert_eq!((g.motion[0], g.motion[2]), (0.0, 1.0));
    }

    #[test]
    fn directional_wind_blows_its_way_with_rolling_gusts() {
        let zone = WindSource {
            direction: Vec3::new(0.0, 0.0, -2.0),
            main: 2.0,
            pulse_magnitude: 1.0,
            pulse_frequency: 0.5,
            ..WindSource::default()
        };
        let wind = Wind { zones: vec![zone], ..Wind::default() };
        // Along -z, never weaker than its main strength, at most twice it.
        let mut strongest = 0.0f32;
        let mut weakest = f32::MAX;
        for step in 0..200 {
            let w = wind.at(Vec3::new(3.0, 0.0, 1.0), step as f32 * 0.05);
            assert!(w.x.abs() < 1e-5 && w.y.abs() < 1e-5 && w.z < 0.0, "{w:?}");
            strongest = strongest.max(-w.z);
            weakest = weakest.min(-w.z);
        }
        assert!((2.0 - 1e-4..2.1).contains(&weakest), "{weakest}");
        assert!(strongest > 3.2 && strongest <= 4.0 + 1e-4, "{strongest}");
        // A gust rolls downwind: what's here now is further along later.
        let speed = gust_speed(2.0);
        for t in [0.0, 0.7, 1.9] {
            let here = gust(0.0, t, 2.0, 1.0, 0.5);
            let downwind = gust(speed * 0.5, t + 0.5, 2.0, 1.0, 0.5);
            assert!((here - downwind).abs() < 1e-4, "{here} {downwind}");
        }
        // No pulse: steady.
        let calm =
            Wind { zones: vec![WindSource { pulse_magnitude: 0.0, ..zone }], ..Wind::default() };
        assert!((calm.at(Vec3::ZERO, 1.0).length() - 2.0).abs() < 1e-5);
    }

    #[test]
    fn spherical_wind_blows_outward_and_fades_at_its_radius() {
        let zone = WindSource {
            spherical: true,
            position: Vec3::new(10.0, 0.0, 0.0),
            radius: 4.0,
            main: 1.0,
            ..WindSource::default()
        };
        let wind = Wind { zones: vec![zone], ..Wind::default() };
        let near = wind.at(Vec3::new(11.0, 0.0, 0.0), 0.0);
        assert!((near - Vec3::new(0.75, 0.0, 0.0)).length() < 1e-5, "{near:?}");
        let other_side = wind.at(Vec3::new(10.0, 0.0, -2.0), 0.0);
        assert!((other_side - Vec3::new(0.0, 0.0, -0.5)).length() < 1e-5, "{other_side:?}");
        assert_eq!(wind.at(Vec3::new(20.0, 0.0, 0.0), 0.0), Vec3::ZERO, "outside");
        assert_eq!(wind.at(zone.position, 0.0), Vec3::ZERO, "at the centre");
        // Two zones add up.
        let both = Wind { zones: vec![zone, zone], ..Wind::default() };
        let twice = both.at(Vec3::new(11.0, 0.0, 0.0), 0.0);
        assert!((twice - near * 2.0).length() < 1e-5);
    }

    #[test]
    fn the_wind_uniform_carries_zones_benders_and_time() {
        let wind = Wind {
            zones: vec![WindSource::default(); MAX_WIND_ZONES + 3],
            benders: (0..MAX_BENDERS + 5)
                .map(|i| Bender { position: Vec3::ZERO, radius: 1.0, strength: i as f32 * 0.1 })
                .collect(),
            time: Some(4.5),
        };
        let u = WindUniform::new(&wind);
        assert_eq!(u.counts, [MAX_WIND_ZONES as f32, MAX_BENDERS as f32, 4.5, 1.0]);
        assert_eq!(u.strengths[1][1], 0.5);
        assert_eq!(u.strengths[15][3], 1.0, "clamped");
        let none = WindUniform::new(&Wind { time: Some(0.0), ..Wind::default() });
        assert_eq!(none.counts, [0.0; 4], "no zones: the gentle default sway");
    }
}
