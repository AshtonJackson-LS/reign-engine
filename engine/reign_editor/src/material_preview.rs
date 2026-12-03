//! The Material editor's preview: a sphere (or cube) shaded on the CPU with
//! the same maths as the renderer's Lit shader (Lambert diffuse, GGX
//! specular, the metallic workflow, normal maps) under a key light and the
//! default sky gradient, so a material can be judged without a scene. It's
//! an approximation of the game's frame: no shadows, fog or post effects.

use reign_assets::{Material, MaterialShader, MetallicChannels, RgbaImage, Surface};

/// A material's maps' images, where it has them.
#[derive(Clone, Copy, Debug, Default)]
pub struct PreviewMaps<'a> {
    pub base: Option<&'a RgbaImage>,
    pub normal: Option<&'a RgbaImage>,
    pub metallic: Option<&'a RgbaImage>,
    pub occlusion: Option<&'a RgbaImage>,
    pub emission: Option<&'a RgbaImage>,
}

/// What the preview shows the material on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PreviewShape {
    #[default]
    Sphere,
    Cube,
}

/// Everything the preview depends on, besides the material's textures.
#[derive(Clone, Debug, PartialEq)]
pub struct PreviewSetup {
    pub shape: PreviewShape,
    /// The key light's angle round the object, in radians (0 is front left).
    pub light_yaw: f32,
    /// The sky gradient behind and around it: sky, horizon, ground (sRGB).
    pub sky: [[u8; 3]; 3],
}

impl Default for PreviewSetup {
    fn default() -> Self {
        PreviewSetup {
            shape: PreviewShape::Sphere,
            light_yaw: 0.6,
            sky: [[95, 135, 200], [190, 200, 215], [70, 62, 55]],
        }
    }
}

type V = [f32; 3];

fn add(a: V, b: V) -> V {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: V, k: f32) -> V {
    [a[0] * k, a[1] * k, a[2] * k]
}
fn mul(a: V, b: V) -> V {
    [a[0] * b[0], a[1] * b[1], a[2] * b[2]]
}
fn dot(a: V, b: V) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V, b: V) -> V {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn normalize(a: V) -> V {
    let l = dot(a, a).sqrt();
    if l > 0.0 { scale(a, 1.0 / l) } else { a }
}
fn mix(a: V, b: V, t: f32) -> V {
    add(scale(a, 1.0 - t), scale(b, t))
}

fn to_linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}
fn to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}
fn linear_rgb(c: [u8; 3]) -> V {
    c.map(|v| to_linear(f32::from(v) / 255.0))
}

/// A texel of `image` at `uv` (wrapping), bilinear, as 0..1 values.
fn sample(image: &RgbaImage, [u, v]: [f32; 2]) -> [f32; 4] {
    let (w, h) = (image.width.max(1) as f32, image.height.max(1) as f32);
    let (x, y) = (u.rem_euclid(1.0) * w - 0.5, v.rem_euclid(1.0) * h - 0.5);
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let texel = |tx: f32, ty: f32| {
        let tx = (tx.rem_euclid(w)) as usize;
        let ty = (ty.rem_euclid(h)) as usize;
        let i = (ty * image.width as usize + tx) * 4;
        let p = image.rgba.get(i..i + 4).unwrap_or(&[255, 255, 255, 255]);
        [p[0], p[1], p[2], p[3]].map(|c| f32::from(c) / 255.0)
    };
    let (a, b, c, d) =
        (texel(x0, y0), texel(x0 + 1.0, y0), texel(x0, y0 + 1.0), texel(x0 + 1.0, y0 + 1.0));
    std::array::from_fn(|i| {
        let top = a[i] + (b[i] - a[i]) * fx;
        let bottom = c[i] + (d[i] - c[i]) * fx;
        top + (bottom - top) * fy
    })
}

/// Where a ray from the viewer at screen point (x, y) (-1..1, y up) meets
/// the shape: its normal, texture coordinates and tangent (the way u grows).
fn hit(shape: PreviewShape, x: f32, y: f32) -> Option<(V, [f32; 2], V)> {
    match shape {
        PreviewShape::Sphere => {
            let r2 = x * x + y * y;
            if r2 > 1.0 {
                return None;
            }
            let n = [x, y, (1.0 - r2).sqrt()];
            let u = n[0].atan2(n[2]) / std::f32::consts::TAU + 0.5;
            let v = n[1].clamp(-1.0, 1.0).acos() / std::f32::consts::PI;
            let t = if n[0].abs() < 0.999 || n[2].abs() > 1e-3 {
                normalize([n[2], 0.0, -n[0]])
            } else {
                [1.0, 0.0, 0.0]
            };
            Some((n, [u, v], t))
        }
        PreviewShape::Cube => {
            // A cube turned to show three faces: view it along (1, 1, 1)
            // tipped back. Solved by ray marching the three visible faces.
            let (yaw, pitch) = (0.6f32, -0.45f32);
            let (sy, cy) = yaw.sin_cos();
            let (sp, cp) = pitch.sin_cos();
            // Camera space to object space: undo the pitch, then the yaw.
            let to_object = |v: V| {
                let v = [v[0], v[1] * cp - v[2] * sp, v[1] * sp + v[2] * cp];
                [v[0] * cy + v[2] * sy, v[1], -v[0] * sy + v[2] * cy]
            };
            let origin = to_object([x * 1.15, y * 1.15, 4.0]);
            let dir = to_object([0.0, 0.0, -1.0]);
            let h = 0.5;
            let mut best: Option<(f32, V, [f32; 2], V)> = None;
            for axis in 0..3 {
                for sign in [-1.0f32, 1.0] {
                    if dir[axis] * sign >= 0.0 {
                        continue;
                    }
                    let t = (sign * h - origin[axis]) / dir[axis];
                    let p = add(origin, scale(dir, t));
                    let (a, b) = ((axis + 1) % 3, (axis + 2) % 3);
                    if p[a].abs() > h || p[b].abs() > h || best.is_some_and(|(bt, ..)| t > bt) {
                        continue;
                    }
                    let mut n = [0.0; 3];
                    n[axis] = sign;
                    let mut tangent = [0.0; 3];
                    tangent[a] = 1.0;
                    let uv = [p[a] + 0.5, 0.5 - p[b]];
                    best = Some((t, n, uv, tangent));
                }
            }
            // Back into camera space for lighting: yaw, then pitch.
            let to_camera = |v: V| {
                let v = [v[0] * cy - v[2] * sy, v[1], v[0] * sy + v[2] * cy];
                [v[0], v[1] * cp + v[2] * sp, -v[1] * sp + v[2] * cp]
            };
            best.map(|(_, n, uv, t)| (to_camera(n), uv, to_camera(t)))
        }
    }
}

fn d_ggx(n_h: f32, a: f32) -> f32 {
    let a2 = a * a;
    let d = n_h * n_h * (a2 - 1.0) + 1.0;
    a2 / (std::f32::consts::PI * d * d + 1e-7)
}

fn v_smith(n_v: f32, n_l: f32, a: f32) -> f32 {
    let gv = n_l * (n_v * (1.0 - a) + a);
    let gl = n_v * (n_l * (1.0 - a) + a);
    0.5 / (gv + gl + 1e-5)
}

fn env_brdf(f0: V, roughness: f32, n_v: f32) -> V {
    let c0 = [-1.0, -0.0275, -0.572, 0.022];
    let c1 = [1.0, 0.0425, 1.04, -0.04];
    let r: [f32; 4] = std::array::from_fn(|i| roughness * c0[i] + c1[i]);
    let a004 = (r[0] * r[0]).min((-9.28 * n_v).exp2()) * r[0] + r[1];
    let ab = [-1.04 * a004 + r[2], 1.04 * a004 + r[3]];
    f0.map(|f| f * ab[0] + ab[1])
}

/// The material on the preview shape, `size` pixels square, as sRGB RGBA
/// bytes. `base` and `normal` are its maps' images, if it has them.
pub fn render(material: &Material, maps: PreviewMaps, setup: &PreviewSetup, size: u32) -> Vec<u8> {
    let (base, normal) = (maps.base, maps.normal);
    let [sky, horizon, ground] = setup.sky.map(linear_rgb);
    let environment = |d: V| {
        if d[1] >= 0.0 {
            mix(horizon, sky, d[1].sqrt())
        } else {
            mix(horizon, ground, (-d[1]).sqrt())
        }
    };
    let irradiance = |n: V| {
        let (up, down) = (mix(horizon, sky, 0.5), mix(horizon, ground, 0.5));
        if n[1] >= 0.0 { mix(horizon, up, n[1]) } else { mix(horizon, down, -n[1]) }
    };
    let to_light = normalize([setup.light_yaw.sin() * -0.8, 0.7, setup.light_yaw.cos() * 0.8]);
    let [r, g, b, a] = material.base_color;
    let tint = [linear_rgb([r, g, b])[0], linear_rgb([r, g, b])[1], linear_rgb([r, g, b])[2]];
    let alpha = f32::from(a) / 255.0;
    let emission_colour = scale(linear_rgb(material.emission), material.emission_intensity);
    let v = [0.0, 0.0, 1.0];
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for py in 0..size {
        for px in 0..size {
            let x = (px as f32 + 0.5) / size as f32 * 2.0 - 1.0;
            let y = 1.0 - (py as f32 + 0.5) / size as f32 * 2.0;
            // Behind: a checkerboard, so transparency shows.
            let check = if ((px / 8) + (py / 8)) % 2 == 0 { 0.16 } else { 0.24 };
            let background = [check; 3];
            let Some((n0, uv, tangent)) = hit(setup.shape, x * 1.08, y * 1.08) else {
                out.extend(background.map(|c| (to_srgb(c) * 255.0).round() as u8));
                out.push(255);
                continue;
            };
            let uv = [
                uv[0] * material.tiling[0] + material.offset[0],
                uv[1] * material.tiling[1] + material.offset[1],
            ];
            let texel = base.map_or([1.0; 4], |img| sample(img, uv));
            // The other maps, as the Lit shader combines them (see the
            // material asset's docs): white where there's no map.
            let surface = maps.metallic.map_or([1.0; 4], |img| sample(img, uv));
            let (metallic, smoothness) = match material.metallic_channels {
                MetallicChannels::Urp => {
                    (material.metallic * surface[0], material.smoothness * surface[3])
                }
                MetallicChannels::Gltf => {
                    (material.metallic * surface[2], 1.0 - (1.0 - material.smoothness) * surface[1])
                }
            };
            let (metallic, smoothness) = (metallic.clamp(0.0, 1.0), smoothness.clamp(0.0, 1.0));
            let perceptual = 1.0 - smoothness;
            let rough = (perceptual * perceptual).max(0.002);
            let occluded = maps.occlusion.map_or(1.0, |img| sample(img, uv)[0]);
            let ao = 1.0 + material.occlusion_strength.clamp(0.0, 1.0) * (occluded - 1.0);
            let glow = maps.emission.map_or([1.0; 4], |img| sample(img, uv));
            let emission = mul(emission_colour, [glow[0], glow[1], glow[2]].map(to_linear));
            let albedo = mul(tint, [to_linear(texel[0]), to_linear(texel[1]), to_linear(texel[2])]);
            let coverage = alpha * texel[3];
            if material.alpha_clip > 0.0 && coverage < material.alpha_clip {
                out.extend(background.map(|c| (to_srgb(c) * 255.0).round() as u8));
                out.push(255);
                continue;
            }
            let mut n = n0;
            if let Some(img) = normal {
                let m = sample(img, uv);
                let m = [m[0] * 2.0 - 1.0, m[1] * 2.0 - 1.0, m[2] * 2.0 - 1.0];
                let t = normalize(add(tangent, scale(n0, -dot(n0, tangent))));
                let b = cross(n0, t);
                n = normalize(add(add(scale(t, m[0]), scale(b, m[1])), scale(n0, m[2])));
            }
            let color = if material.shader == MaterialShader::Unlit {
                add(albedo, emission)
            } else {
                let diffuse = scale(albedo, 1.0 - metallic);
                let f0 = mix([0.04; 3], albedo, metallic);
                let n_l = dot(n, to_light).max(0.0);
                let n_v = dot(n, v).max(1e-4);
                let mut c = [0.0; 3];
                if n_l > 0.0 {
                    let h = normalize(add(v, to_light));
                    let v_h = dot(v, h).max(0.0);
                    let fresnel = f0.map(|f| f + (1.0 - f) * (1.0 - v_h).powi(5));
                    let spec = d_ggx(dot(n, h).max(0.0), rough) * v_smith(n_v, n_l, rough);
                    let lit = add(diffuse, scale(fresnel, spec * std::f32::consts::PI));
                    c = scale(lit, n_l * 1.2);
                }
                // The sky, reflected: sharper on smoother surfaces.
                let reflected = add(scale(n, 2.0 * dot(n, v)), scale(v, -1.0));
                let seen = mix(environment(reflected), irradiance(reflected), perceptual);
                // Occlusion darkens only the light from all round.
                let indirect =
                    add(mul(irradiance(n), diffuse), mul(seen, env_brdf(f0, perceptual, n_v)));
                add(add(c, scale(indirect, ao)), emission)
            };
            let shown = if material.surface == Surface::Transparent {
                mix(background, color, coverage)
            } else {
                color
            };
            out.extend(shown.map(|c| (to_srgb(c) * 255.0).round() as u8));
            out.push(255);
        }
    }
    out
}

/// A mesh drawn small for the Project panel: fitted to the square, seen
/// from a three-quarter view, grey and shaded by which way each face
/// points, on a transparent background. Drawn on the CPU with a depth
/// buffer, so it needs no GPU. RGBA bytes, unpremultiplied.
pub fn mesh_thumbnail(mesh: &reign_assets::Mesh, size: u32) -> Vec<u8> {
    let mut out = vec![0u8; (size * size * 4) as usize];
    if mesh.positions.is_empty() {
        return out;
    }
    // Fit the mesh into a unit sphere round its box's middle.
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for p in &mesh.positions {
        for i in 0..3 {
            lo[i] = lo[i].min(p[i]);
            hi[i] = hi[i].max(p[i]);
        }
    }
    let centre: V = std::array::from_fn(|i| (lo[i] + hi[i]) * 0.5);
    let reach = mesh
        .positions
        .iter()
        .map(|p| dot(add(*p, scale(centre, -1.0)), add(*p, scale(centre, -1.0))).sqrt())
        .fold(1e-6, f32::max);
    // A three-quarter view: turned and tipped, orthographic.
    let (yaw, pitch) = (0.6f32, 0.45f32);
    let (sy, cy) = yaw.sin_cos();
    let (sp, cp) = pitch.sin_cos();
    let view = |p: V| {
        let x = p[0] * cy - p[2] * sy;
        let z = p[0] * sy + p[2] * cy;
        [x, p[1] * cp - z * sp, p[1] * sp + z * cp]
    };
    let points: Vec<V> = mesh
        .positions
        .iter()
        .map(|p| view(scale(add(*p, scale(centre, -1.0)), 0.92 / reach)))
        .collect();
    let to_light = normalize([-0.5, 0.7, 0.6]);
    let half = size as f32 * 0.5;
    let mut depth = vec![f32::MIN; (size * size) as usize];
    for tri in mesh.indices.as_chunks::<3>().0 {
        let [a, b, c] = tri.map(|i| points.get(i as usize).copied());
        let (Some(a), Some(b), Some(c)) = (a, b, c) else { continue };
        let n = normalize(cross(add(b, scale(a, -1.0)), add(c, scale(a, -1.0))));
        // Both faces show; light by whichever faces the viewer.
        let n = if n[2] < 0.0 { scale(n, -1.0) } else { n };
        let shade = 0.35 + 0.65 * dot(n, to_light).max(0.0);
        let screen = |p: V| [half + p[0] * half, half - p[1] * half, p[2]];
        let (sa, sb, sc) = (screen(a), screen(b), screen(c));
        let area = (sb[0] - sa[0]) * (sc[1] - sa[1]) - (sb[1] - sa[1]) * (sc[0] - sa[0]);
        if area.abs() < 1e-9 {
            continue;
        }
        let x0 = sa[0].min(sb[0]).min(sc[0]).floor().max(0.0) as u32;
        let x1 = (sa[0].max(sb[0]).max(sc[0]).ceil() as u32).min(size - 1);
        let y0 = sa[1].min(sb[1]).min(sc[1]).floor().max(0.0) as u32;
        let y1 = (sa[1].max(sb[1]).max(sc[1]).ceil() as u32).min(size - 1);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let w0 = ((sb[0] - px) * (sc[1] - py) - (sb[1] - py) * (sc[0] - px)) / area;
                let w1 = ((sc[0] - px) * (sa[1] - py) - (sc[1] - py) * (sa[0] - px)) / area;
                let w2 = 1.0 - w0 - w1;
                if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                    continue;
                }
                let z = w0 * sa[2] + w1 * sb[2] + w2 * sc[2];
                let i = (y * size + x) as usize;
                if z <= depth[i] {
                    continue;
                }
                depth[i] = z;
                let v = (to_srgb(0.55 * shade) * 255.0).round() as u8;
                out[i * 4..i * 4 + 4].copy_from_slice(&[v, v, v.saturating_add(8), 255]);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(image: &[u8], size: u32, x: u32, y: u32) -> [u8; 3] {
        let i = ((y * size + x) * 4) as usize;
        [image[i], image[i + 1], image[i + 2]]
    }

    #[test]
    fn the_sphere_shows_the_base_colour_and_the_background_round_it() {
        let red = Material { base_color: [220, 30, 30, 255], ..Material::default() };
        let image = render(&red, PreviewMaps::default(), &PreviewSetup::default(), 64);
        assert_eq!(image.len(), 64 * 64 * 4);
        let middle = px(&image, 64, 32, 32);
        assert!(middle[0] > middle[1] * 2 && middle[0] > middle[2] * 2, "{middle:?}");
        let corner = px(&image, 64, 1, 1);
        assert_eq!(corner[0], corner[1], "grey checkerboard behind");
    }

    #[test]
    fn smooth_metal_reflects_the_sky_and_rough_paint_doesnt() {
        let setup = PreviewSetup { light_yaw: 3.0, ..PreviewSetup::default() };
        let mirror = Material {
            metallic: 1.0,
            smoothness: 1.0,
            base_color: [255; 4],
            ..Material::default()
        };
        let image = render(&mirror, PreviewMaps::default(), &setup, 64);
        // Near the top the sphere faces up and reflects the blue sky.
        let top = px(&image, 64, 32, 6);
        assert!(top[2] > top[0], "{top:?}");
        // Near the bottom it reflects the brown ground.
        let bottom = px(&image, 64, 32, 58);
        assert!(bottom[0] >= bottom[2], "{bottom:?}");
    }

    #[test]
    fn unlit_shows_its_colour_exactly_and_transparency_lets_the_checks_through() {
        let unlit = Material {
            shader: MaterialShader::Unlit,
            base_color: [0, 200, 0, 255],
            ..Material::default()
        };
        let image = render(&unlit, PreviewMaps::default(), &PreviewSetup::default(), 32);
        assert_eq!(px(&image, 32, 16, 16), [0, 200, 0]);
        let glass = Material { surface: Surface::Transparent, base_color: [0, 200, 0, 0], ..unlit };
        let image = render(&glass, PreviewMaps::default(), &PreviewSetup::default(), 32);
        let c = px(&image, 32, 16, 16);
        assert_eq!(c[0], c[1], "fully see-through: only the grey checks");
    }

    #[test]
    fn textures_are_sampled_with_tiling_and_alpha_clip_cuts_holes() {
        // Left half red, right half blue.
        let base = RgbaImage { rgba: vec![255, 0, 0, 255, 0, 0, 255, 0], width: 2, height: 1 };
        let m = Material { shader: MaterialShader::Unlit, ..Material::default() };
        let setup = PreviewSetup { shape: PreviewShape::Cube, ..PreviewSetup::default() };
        let image =
            render(&m, PreviewMaps { base: Some(&base), ..PreviewMaps::default() }, &setup, 64);
        let reds = image.chunks(4).filter(|p| p[0] > 200 && p[2] < 50).count();
        let blues = image.chunks(4).filter(|p| p[2] > 200 && p[0] < 50).count();
        assert!(reds > 100 && blues > 0, "{reds} red, {blues} blue");
        // Clipping away the see-through blue half leaves only red and checks.
        let clipped = Material { alpha_clip: 0.5, ..m };
        let image = render(
            &clipped,
            PreviewMaps { base: Some(&base), ..PreviewMaps::default() },
            &setup,
            64,
        );
        assert_eq!(image.chunks(4).filter(|p| p[2] > 200 && p[0] < 50).count(), 0);
    }

    #[test]
    fn a_normal_map_changes_the_shading() {
        let flat = RgbaImage { rgba: vec![128, 128, 255, 255], width: 1, height: 1 };
        let tilted = RgbaImage { rgba: vec![230, 128, 200, 255], width: 1, height: 1 };
        let m = Material::default();
        let setup = PreviewSetup::default();
        let plain = render(&m, PreviewMaps::default(), &setup, 32);
        let with_flat =
            render(&m, PreviewMaps { normal: Some(&flat), ..PreviewMaps::default() }, &setup, 32);
        let with_tilt =
            render(&m, PreviewMaps { normal: Some(&tilted), ..PreviewMaps::default() }, &setup, 32);
        let differences =
            |a: &[u8], b: &[u8]| a.iter().zip(b).filter(|(x, y)| x.abs_diff(**y) > 3).count();
        assert!(differences(&plain, &with_flat) < 40, "a flat map changes almost nothing");
        assert!(differences(&plain, &with_tilt) > 200, "a tilted one does");
    }

    #[test]
    fn occlusion_darkens_and_an_emission_map_shapes_the_glow() {
        let black = RgbaImage { rgba: vec![0, 0, 0, 255], width: 1, height: 1 };
        let setup = PreviewSetup { light_yaw: std::f32::consts::PI, ..PreviewSetup::default() };
        let m = Material::default();
        let lit = render(&m, PreviewMaps::default(), &setup, 32);
        let dark = render(
            &m,
            PreviewMaps { occlusion: Some(&black), ..PreviewMaps::default() },
            &setup,
            32,
        );
        let mid = |img: &[u8]| px(img, 32, 16, 16)[0];
        assert!(mid(&dark) < mid(&lit), "{} vs {}", mid(&dark), mid(&lit));
        let glowing = Material {
            shader: MaterialShader::Unlit,
            base_color: [0, 0, 0, 255],
            emission: [255, 255, 255],
            ..Material::default()
        };
        let red = RgbaImage { rgba: vec![255, 0, 0, 255], width: 1, height: 1 };
        let image = render(
            &glowing,
            PreviewMaps { emission: Some(&red), ..PreviewMaps::default() },
            &setup,
            32,
        );
        assert_eq!(px(&image, 32, 16, 16), [255, 0, 0]);
    }

    #[test]
    fn a_metallic_map_follows_its_channel_layout() {
        let setup = PreviewSetup { light_yaw: 3.0, ..PreviewSetup::default() };
        let metal = Material { metallic: 1.0, smoothness: 0.5, ..Material::default() };
        // Red 0, green half, blue and alpha full.
        let map = RgbaImage { rgba: vec![0, 128, 255, 255], width: 1, height: 1 };
        let maps = PreviewMaps { metallic: Some(&map), ..PreviewMaps::default() };
        let plain = render(&metal, PreviewMaps::default(), &setup, 32);
        // URP: red 0 turns the metal off; alpha 1 keeps smoothness 0.5.
        let urp = render(&metal, maps, &setup, 32);
        let urp_reference = render(
            &Material { metallic: 0.0, ..metal.clone() },
            PreviewMaps::default(),
            &setup,
            32,
        );
        assert!(urp != plain && urp == urp_reference, "URP reads metallic from red");
        // glTF: blue 1 keeps it metal; roughness 0.5 x half green = 0.25.
        let gltf_material = Material { metallic_channels: MetallicChannels::Gltf, ..metal.clone() };
        let gltf = render(&gltf_material, maps, &setup, 32);
        let gltf_reference = render(
            &Material { smoothness: 1.0 - 0.5 * (128.0 / 255.0), ..metal.clone() },
            PreviewMaps::default(),
            &setup,
            32,
        );
        let close = gltf.iter().zip(&gltf_reference).all(|(a, b)| a.abs_diff(*b) <= 2);
        assert!(gltf != plain && close, "glTF reads metallic from blue, roughness from green");
    }

    #[test]
    fn a_mesh_thumbnail_fills_the_square_with_a_shaded_shape() {
        // A cube: eight corners, twelve triangles.
        let positions: Vec<[f32; 3]> = (0..8)
            .map(|i| {
                [
                    (i & 1) as f32 * 2.0 - 1.0,
                    ((i >> 1) & 1) as f32 * 2.0 - 1.0,
                    ((i >> 2) & 1) as f32 * 2.0 - 1.0,
                ]
            })
            .collect();
        let indices = vec![
            0, 1, 3, 0, 3, 2, 4, 6, 7, 4, 7, 5, 0, 4, 5, 0, 5, 1, 2, 3, 7, 2, 7, 6, 0, 2, 6, 0, 6,
            4, 1, 5, 7, 1, 7, 3,
        ];
        let mesh = reign_assets::Mesh { positions, indices, ..reign_assets::Mesh::default() };
        let image = mesh_thumbnail(&mesh, 48);
        let covered = image.chunks(4).filter(|p| p[3] == 255).count();
        assert!(covered > 48 * 48 / 4, "the cube fills a good part: {covered}");
        assert_eq!(&image[0..4], &[0, 0, 0, 0], "a clear corner");
        // Its faces are lit differently.
        let shades: std::collections::BTreeSet<u8> =
            image.chunks(4).filter(|p| p[3] == 255).map(|p| p[0]).collect();
        assert!(shades.len() >= 2, "{shades:?}");
        assert_eq!(mesh_thumbnail(&reign_assets::Mesh::default(), 8), vec![0; 8 * 8 * 4]);
    }
}
