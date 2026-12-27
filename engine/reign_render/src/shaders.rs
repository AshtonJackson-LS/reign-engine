//! WGSL sources. Kept inline until the asset pipeline can hot reload them.

pub const RECT: &str = r#"
// World view in world pixels; must match VIEW_WIDTH/VIEW_HEIGHT.
const VIEW: vec2<f32> = vec2<f32>(640.0, 360.0);

struct Rect {
    @location(0) pos: vec2<f32>,
    @location(1) edge_x: vec2<f32>,
    @location(2) edge_y: vec2<f32>,
    @location(3) color: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) i: u32, rect: Rect) -> VsOut {
    // Two triangles: 0-1-2, 2-1-3 over corners (0,0) (1,0) (0,1) (1,1).
    var corners = array<vec2<f32>, 6>(
        vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(0.0, 1.0),
        vec2(0.0, 1.0), vec2(1.0, 0.0), vec2(1.0, 1.0),
    );
    let c = corners[i];
    let px = rect.pos + c.x * rect.edge_x + c.y * rect.edge_y;
    let ndc = px / VIEW * 2.0 - 1.0;
    var out: VsOut;
    out.clip = vec4(ndc.x, -ndc.y, 0.0, 1.0);
    out.color = rect.color;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return in.color;
}
"#;

pub const SPRITE: &str = r#"
// World view in world pixels; must match VIEW_WIDTH/VIEW_HEIGHT.
const VIEW: vec2<f32> = vec2<f32>(640.0, 360.0);

@group(0) @binding(0) var sheet: texture_2d<f32>;
@group(0) @binding(1) var pixel_sampler: sampler;

struct Sprite {
    @location(0) pos: vec2<f32>,
    @location(1) size: vec2<f32>,
    @location(2) uv_min: vec2<f32>,
    @location(3) uv_max: vec2<f32>,
    @location(4) color: vec4<f32>,
    @location(5) crimson: vec2<f32>,
    // How far the top edge leans sideways, in pixels.
    @location(7) sway: f32,
    // Turned and scaled about `pivot`: the images of the x and y axes.
    @location(8) turn: vec4<f32>,
    @location(9) pivot: vec2<f32>,
};

// A corner of a sprite, turned about its pivot. An unturned sprite keeps
// its corners exactly, so pixel art stays on the pixel grid.
fn turned(p: vec2<f32>, turn: vec4<f32>, pivot: vec2<f32>) -> vec2<f32> {
    if all(turn == vec4(1.0, 0.0, 0.0, 1.0)) {
        return p;
    }
    return pivot + mat2x2<f32>(turn.xy, turn.zw) * (p - pivot);
}

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) local: vec2<f32>,
    @location(3) @interpolate(flat) crimson: vec2<f32>,
    @location(4) @interpolate(flat) bounds: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) i: u32, s: Sprite) -> VsOut {
    var corners = array<vec2<f32>, 6>(
        vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(0.0, 1.0),
        vec2(0.0, 1.0), vec2(1.0, 0.0), vec2(1.0, 1.0),
    );
    let c = corners[i];
    let ndc = turned(s.pos + c * s.size + vec2(s.sway * (1.0 - c.y), 0.0), s.turn, s.pivot) / VIEW * 2.0 - 1.0;
    var out: VsOut;
    out.clip = vec4(ndc.x, -ndc.y, 0.0, 1.0);
    out.uv = mix(s.uv_min, s.uv_max, c);
    out.color = s.color;
    out.local = c;
    out.crimson = s.crimson;
    out.bounds = vec4(min(s.uv_min, s.uv_max), max(s.uv_min, s.uv_max));
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let base = textureSample(sheet, pixel_sampler, in.uv) * in.color;
    if in.crimson.y <= 0.0 {
        return base;
    }
    let texel = 1.0 / vec2<f32>(textureDimensions(sheet));
    let lo = in.bounds.xy + texel * 0.5;
    let hi = in.bounds.zw - texel * 0.5;
    // Two source texels form a crisp one-world-pixel inner rim. Clamp
    // samples to this animation cell so neighboring frames cannot bleed.
    let left = textureSampleLevel(sheet, pixel_sampler, clamp(in.uv - vec2(texel.x * 2.0, 0.0), lo, hi), 0.0).a;
    let right = textureSampleLevel(sheet, pixel_sampler, clamp(in.uv + vec2(texel.x * 2.0, 0.0), lo, hi), 0.0).a;
    let up = textureSampleLevel(sheet, pixel_sampler, clamp(in.uv - vec2(0.0, texel.y * 2.0), lo, hi), 0.0).a;
    let down = textureSampleLevel(sheet, pixel_sampler, clamp(in.uv + vec2(0.0, texel.y * 2.0), lo, hi), 0.0).a;
    let rim = 1.0 - min(min(left, right), min(up, down));
    let time = in.crimson.x;
    let warp = sin(in.local.x * 19.0 + time * 2.0) * 0.65;
    let flow = sin(in.local.y * 38.0 + in.local.x * 9.0 + time * 4.0 + warp);
    let ribbon = pow(0.5 + flow * 0.5, 10.0);
    let ember = vec3<f32>(1.15, 0.025, 0.045);
    let core = vec3<f32>(1.25, 0.16, 0.12);
    let energy = ember * (0.035 + ribbon * 0.32) + core * rim * 0.6;
    // Keep the original silhouette and damage/invulnerability opacity.
    return vec4(base.rgb + energy * in.crimson.y, base.a);
}
"#;

/// A point light in the light map: a soft disc, brightest in the middle.
///
/// Where the material target says a pixel has maps (alpha 1), the light is
/// shaded by the pixel's normal and scaled by its light mask; elsewhere it is
/// the plain radial light it always was. The material target is the same size
/// as the light map and holds, per pixel, the normal's x and y in red and
/// green (0.5 is zero), the mask in blue, and in alpha whether the pixel has
/// maps (over a half) and is a figure's: 0 and 1 are scenery without and with
/// maps, 0.3 and 0.75 figures.
/// `reign_assets::lighting::shade_pixel` is the same formula, for the editor.
pub const LIGHT: &str = r#"
const VIEW: vec2<f32> = vec2<f32>(640.0, 360.0);

@group(0) @binding(0) var material: texture_2d<f32>;
@group(0) @binding(1) var material_sampler: sampler;

struct Light {
    @location(0) pos: vec2<f32>,
    @location(1) radius: f32,
    @location(2) height: f32,
    @location(3) color: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) world: vec2<f32>,
    @location(3) @interpolate(flat) centre: vec2<f32>,
    @location(4) @interpolate(flat) height: f32,
};

@vertex
fn vs_main(@builtin(vertex_index) i: u32, l: Light) -> VsOut {
    var corners = array<vec2<f32>, 6>(
        vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(-1.0, 1.0),
        vec2(-1.0, 1.0), vec2(1.0, -1.0), vec2(1.0, 1.0),
    );
    let c = corners[i];
    let world = l.pos + c * l.radius;
    let ndc = world / VIEW * 2.0 - 1.0;
    var out: VsOut;
    out.clip = vec4(ndc.x, -ndc.y, 0.0, 1.0);
    out.local = c;
    out.color = l.color;
    out.world = world;
    out.centre = l.pos;
    out.height = l.height;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let d2 = dot(in.local, in.local);
    // Smooth to zero at the radius, with a hot core like a real falloff.
    let edge = clamp(1.0 - d2, 0.0, 1.0);
    let f = edge * edge / (1.0 + 8.0 * d2);
    let m = textureSampleLevel(material, material_sampler, in.world / VIEW, 0.0);
    // The light may be kept to scenery (1) or to figures (2).
    let figure = m.a > 0.15 && m.a < 0.9;
    if (u32(in.color.a + 0.5) & select(1u, 2u, figure)) == 0u {
        return vec4(0.0);
    }
    var shade = 1.0;
    var glow = 0.0;
    // A light behind the sprites (negative height) is a rim light: it
    // reaches only sprites with normal maps, and only their edges that turn
    // towards it. It lights nothing else.
    let rim = in.height < 0.0;
    if rim && m.a <= 0.5 {
        shade = 0.0;
    }
    if m.a > 0.5 {
        let xy = m.rg * 2.0 - 1.0;
        let n = vec3(xy, sqrt(max(1.0 - dot(xy, xy), 0.0)));
        // Image y grows down, normals have up as positive.
        let to_light = in.centre - in.world;
        let v = vec3(to_light.x, -to_light.y, in.height);
        // Not normalize(): a light at height 0 right on a pixel's centre
        // would be a zero vector, which some GPUs (Vulkan) turn into NaN, and
        // the bloom blur spreads a NaN over much of the frame.
        let l = v / max(length(v), 1e-6);
        if rim {
            // Edges catch it whatever the art's painted shading says: by how
            // far each pixel's surface turns across the screen (pixel art's
            // normals tilt gently) towards the light beside it, and, as the
            // light sits more directly behind (its depth against its
            // distance across), all round the outline.
            let across = vec2(to_light.x, -to_light.y);
            let reach = length(across);
            let behind = -in.height;
            let toward = max(dot(xy, across / max(reach, 1e-3)), 0.0);
            let around = length(xy);
            let k = behind * behind / (behind * behind + reach * reach);
            let edge = mix(toward, around, k);
            // Only steep turns: the silhouette's bevel, not the gentle
            // facets inside the figure.
            shade = smoothstep(0.42, 0.85, edge) * 1.6;
            // And glow there (light wrap): how much, in the alpha.
            glow = shade * f * max(in.color.r, max(in.color.g, in.color.b));
        } else {
            shade = max(dot(n, l), 0.0) * m.b;
        }
    }
    return vec4(in.color.rgb * f * shade, glow);
}
"#;

/// The sprites again, into the material target: each solid pixel of a sprite
/// writes its material (or nothing, for a sprite without maps), so what is
/// frontmost at a pixel decides how lights shade it.
pub const SPRITE_MATERIAL: &str = r#"
const VIEW: vec2<f32> = vec2<f32>(640.0, 360.0);

@group(0) @binding(0) var sheet: texture_2d<f32>;
@group(0) @binding(1) var pixel_sampler: sampler;
@group(1) @binding(0) var material: texture_2d<f32>;
@group(1) @binding(1) var material_sampler: sampler;

struct Sprite {
    @location(0) pos: vec2<f32>,
    @location(1) size: vec2<f32>,
    @location(2) uv_min: vec2<f32>,
    @location(3) uv_max: vec2<f32>,
    @location(4) color: vec4<f32>,
    @location(5) crimson: vec2<f32>,
    // How far the top edge leans sideways, in pixels.
    @location(7) sway: f32,
    // Turned and scaled about `pivot`: the images of the x and y axes.
    @location(8) turn: vec4<f32>,
    @location(9) pivot: vec2<f32>,
    // 1 for a figure's sprite.
    @location(10) layer: f32,
};

// A corner of a sprite, turned about its pivot. An unturned sprite keeps
// its corners exactly, so pixel art stays on the pixel grid.
fn turned(p: vec2<f32>, turn: vec4<f32>, pivot: vec2<f32>) -> vec2<f32> {
    if all(turn == vec4(1.0, 0.0, 0.0, 1.0)) {
        return p;
    }
    return pivot + mat2x2<f32>(turn.xy, turn.zw) * (p - pivot);
}

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) alpha: f32,
    // 1 when the sprite is drawn mirrored (its u runs backwards).
    @location(2) @interpolate(flat) mirrored: f32,
    // How the sprite is turned, to turn its normals with it.
    @location(3) @interpolate(flat) turn: vec4<f32>,
    @location(4) @interpolate(flat) layer: f32,
};

@vertex
fn vs_main(@builtin(vertex_index) i: u32, s: Sprite) -> VsOut {
    var corners = array<vec2<f32>, 6>(
        vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(0.0, 1.0),
        vec2(0.0, 1.0), vec2(1.0, 0.0), vec2(1.0, 1.0),
    );
    let c = corners[i];
    let ndc = turned(s.pos + c * s.size + vec2(s.sway * (1.0 - c.y), 0.0), s.turn, s.pivot) / VIEW * 2.0 - 1.0;
    var out: VsOut;
    out.clip = vec4(ndc.x, -ndc.y, 0.0, 1.0);
    out.uv = mix(s.uv_min, s.uv_max, c);
    out.alpha = s.color.a;
    out.layer = s.layer;
    out.mirrored = select(0.0, 1.0, s.uv_max.x < s.uv_min.x);
    out.turn = s.turn;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let coverage = textureSampleLevel(sheet, pixel_sampler, in.uv, 0.0).a * in.alpha;
    if coverage < 0.5 {
        discard;
    }
    var m = textureSampleLevel(material, material_sampler, in.uv, 0.0);
    // A mirrored sprite's surfaces face the other way: flip the normal's x.
    if in.mirrored > 0.5 {
        m.r = 1.0 - m.r;
    }
    // A turned sprite's surfaces turn with it. Normals keep y up and the
    // turn is in y-down view space, so flip y on the way in and out.
    if !all(in.turn == vec4(1.0, 0.0, 0.0, 1.0)) {
        let n = m.rg * 2.0 - 1.0;
        let t = mat2x2<f32>(in.turn.xy, in.turn.zw) * vec2(n.x, -n.y);
        let len = max(length(t), 1e-6);
        let along = t / len * length(n);
        m = vec4(vec2(along.x, -along.y) * 0.5 + 0.5, m.b, m.a);
    }
    // A figure's alpha says so, and still whether it has maps.
    if in.layer > 0.5 {
        m.a = select(0.3, 0.75, m.a > 0.5);
    }
    return m;
}
"#;

/// One oversized triangle covering the target, with uv 0..1 across it.
pub const FULLSCREEN: &str = r#"
struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> VsOut {
    let uv = vec2(f32((i << 1u) & 2u), f32(i & 2u));
    var out: VsOut;
    out.clip = vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    out.uv = uv;
    return out;
}
"#;

/// Must match `PostUniform` in post.rs.
pub const POST_UNIFORM: &str = r#"
struct Post {
    shaft: vec4<f32>,
    shaft_color: vec4<f32>,
    bloom: vec4<f32>,
    grade: vec4<f32>,
    lift: vec4<f32>,
    gain: vec4<f32>,
    time: vec4<f32>,
    // Chromatic aberration, tonemapping, white balance on, distortion on.
    effects: vec4<f32>,
    // Intensity, angle, spread, 1 / scale.
    distortion: vec4<f32>,
    balance: array<vec4<f32>, 3>,
    bloom_tint: vec4<f32>,
    // Roll: cos, sin, 1 / cover zoom, aspect (zero when level).
    roll: vec4<f32>,
    // Anamorphic streaks, lens dirt, light wrap, unused.
    lens: vec4<f32>,
    streak_tint: vec4<f32>,
    // Glow over figures: share from behind, share on the side facing it, how
    // far in that fades (view pixels), whether either differs from all.
    figure: vec4<f32>,
};
"#;

/// The lit world, keeping only what's brighter than the threshold.
pub const PREFILTER: &str = r#"
@group(0) @binding(0) var world: texture_2d<f32>;
@group(0) @binding(1) var light: texture_2d<f32>;
@group(0) @binding(2) var lin: sampler;
@group(0) @binding(3) var<uniform> post: Post;

// Rim lights' glow (light wrap), coloured by the light it came with.
fn wrap(lt: vec4<f32>) -> vec3<f32> {
    let tint = lt.rgb / max(max(lt.r, max(lt.g, lt.b)), 1e-3);
    return tint * lt.a * post.lens.z;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let lt = textureSample(light, lin, in.uv);
    let c = textureSample(world, lin, in.uv).rgb * lt.rgb + wrap(lt);
    let threshold = post.bloom.y;
    let knee = post.bloom.z;
    let bright = max(c.r, max(c.g, c.b));
    // Soft knee: ease in over the knee instead of a hard cut.
    var soft = clamp(bright - threshold + knee, 0.0, 2.0 * knee);
    soft = soft * soft / (4.0 * knee + 1e-4);
    let w = max(soft, bright - threshold) / max(bright, 1e-4);
    return vec4(c * w, 1.0);
}
"#;

/// Dual-filter blur, down half a size.
pub const DOWN: &str = r#"
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var lin: sampler;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let t = 1.0 / vec2<f32>(textureDimensions(src));
    var c = textureSample(src, lin, in.uv).rgb * 4.0;
    c += textureSample(src, lin, in.uv - t).rgb;
    c += textureSample(src, lin, in.uv + t).rgb;
    c += textureSample(src, lin, in.uv + vec2(t.x, -t.y)).rgb;
    c += textureSample(src, lin, in.uv - vec2(t.x, -t.y)).rgb;
    return vec4(c / 8.0, 1.0);
}
"#;

/// Dual-filter blur, up a size, added onto the level above.
pub const UP: &str = r#"
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var lin: sampler;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let t = 1.0 / vec2<f32>(textureDimensions(src));
    var c = textureSample(src, lin, in.uv + vec2(-2.0 * t.x, 0.0)).rgb;
    c += textureSample(src, lin, in.uv + vec2(2.0 * t.x, 0.0)).rgb;
    c += textureSample(src, lin, in.uv + vec2(0.0, -2.0 * t.y)).rgb;
    c += textureSample(src, lin, in.uv + vec2(0.0, 2.0 * t.y)).rgb;
    c += textureSample(src, lin, in.uv + vec2(-t.x, -t.y)).rgb * 2.0;
    c += textureSample(src, lin, in.uv + vec2(t.x, -t.y)).rgb * 2.0;
    c += textureSample(src, lin, in.uv + vec2(-t.x, t.y)).rgb * 2.0;
    c += textureSample(src, lin, in.uv + vec2(t.x, t.y)).rgb * 2.0;
    return vec4(c / 12.0, 1.0);
}
"#;

/// God rays: march from each pixel towards the light, gathering the bright
/// pass near it, each step fainter.
pub const SHAFTS: &str = r#"
@group(0) @binding(0) var bright: texture_2d<f32>;
@group(0) @binding(1) var lin: sampler;
@group(0) @binding(2) var<uniform> post: Post;

const STEPS: i32 = 48;
const ASPECT: f32 = 360.0 / 640.0;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let centre = post.shaft.xy;
    let decay = post.shaft.w;
    let reach = post.shaft_color.w;
    let step = (in.uv - centre) / f32(STEPS) * 0.9;
    var uv = in.uv;
    var fall = 1.0;
    var sum = vec3(0.0);
    for (var i = 0; i < STEPS; i += 1) {
        uv -= step;
        let d = (uv - centre) * vec2(1.0, ASPECT);
        // Only the glow around the light casts rays.
        let near = 1.0 - smoothstep(0.0, reach, length(d));
        sum += textureSampleLevel(bright, lin, uv, 0.0).rgb * near * fall;
        fall *= decay;
    }
    return vec4(sum / f32(STEPS) * post.shaft_color.rgb, 1.0);
}
"#;

/// Lights the world, adds bloom and rays, tone maps and grades.
pub const COMPOSITE: &str = r#"
@group(0) @binding(0) var world: texture_2d<f32>;
@group(0) @binding(1) var light: texture_2d<f32>;
@group(0) @binding(2) var bloom: texture_2d<f32>;
@group(0) @binding(3) var shafts: texture_2d<f32>;
@group(0) @binding(4) var lin: sampler;
@group(0) @binding(5) var pixel: sampler;
@group(0) @binding(6) var<uniform> post: Post;
@group(0) @binding(7) var material: texture_2d<f32>;

// Leaves colours below the knee as drawn and rolls highlights off softly.
fn shoulder(x: vec3<f32>) -> vec3<f32> {
    let k = 0.8;
    let over = max(x - k, vec3(0.0));
    let rolled = k + (1.0 - k) * (1.0 - exp(-over / (1.0 - k)));
    return select(x, rolled, x > vec3(k));
}

fn hash(p: vec2<f32>) -> f32 {
    return fract(sin(dot(p, vec2(12.9898, 78.233))) * 43758.5453);
}

// URP's Neutral curve.
fn neutral_curve(x: vec3<f32>) -> vec3<f32> {
    let a = 0.2;
    let b = 0.29;
    let c = 0.24;
    let d = 0.272;
    let e = 0.02;
    let f = 0.3;
    return (x * (a * x + c * b) + d * e) / (x * (a * x + b) + d * f) - e / f;
}

fn neutral(x: vec3<f32>) -> vec3<f32> {
    let white = 1.0 / neutral_curve(vec3(5.3)).x;
    return neutral_curve(x * white) * white;
}

// ACES, Stephen Hill's fit of the reference transform.
fn aces(x: vec3<f32>) -> vec3<f32> {
    let into = mat3x3<f32>(
        vec3(0.59719, 0.07600, 0.02840),
        vec3(0.35458, 0.90834, 0.13383),
        vec3(0.04823, 0.01566, 0.83777),
    );
    let out = mat3x3<f32>(
        vec3(1.60475, -0.10208, -0.00327),
        vec3(-0.53108, 1.10813, -0.07276),
        vec3(-0.07367, -0.00605, 1.07602),
    );
    let v = into * x;
    let fitted = (v * (v + 0.0245786) - 0.000090537) / (v * (0.983729 * v + 0.4329510) + 0.238081);
    return clamp(out * fitted, vec3(0.0), vec3(1.0));
}

fn tonemap(x: vec3<f32>) -> vec3<f32> {
    let mode = post.effects.y;
    if mode < 0.5 {
        return shoulder(x);
    } else if mode < 1.5 {
        return x;
    } else if mode < 2.5 {
        return neutral(x);
    }
    return aces(x);
}

// URP's lens distortion: barrel when the intensity is positive.
fn distort(uv: vec2<f32>) -> vec2<f32> {
    let d = post.distortion;
    let at = (uv - 0.5) * d.w + 0.5;
    let r = at - 0.5;
    let ru = max(length(r), 1e-5);
    var k: f32;
    if d.x > 0.0 {
        k = tan(ru * d.y) / (ru * d.z);
    } else {
        k = d.y * atan(ru * d.z) / ru;
    }
    return at + r * (k - 1.0);
}

// The camera's roll: the frame turned about its centre, zoomed in so its
// corners stay covered.
fn roll(uv: vec2<f32>) -> vec2<f32> {
    let r = post.roll;
    let p = (uv - 0.5) * vec2(r.w, 1.0) * r.z;
    let q = vec2(p.x * r.x - p.y * r.y, p.x * r.y + p.y * r.x);
    return q / vec2(r.w, 1.0) + 0.5;
}

// Light wrap: rim lights' glow (the light map's alpha) gathered from a
// ring round the pixel, so it bleeds a few pixels past the silhouette, and
// coloured by the light there.
fn wrap_glow(uv: vec2<f32>) -> vec3<f32> {
    let px = vec2(1.0 / 640.0, 1.0 / 360.0);
    var a = textureSample(light, lin, uv).a;
    var rgb = textureSample(light, lin, uv).rgb;
    for (var i = 0; i < 8; i++) {
        let ang = f32(i) * 0.785398;
        let dir = vec2(cos(ang), sin(ang));
        let near = textureSample(light, lin, uv + dir * px * 1.5);
        let far = textureSample(light, lin, uv + dir * px * 3.5);
        a += near.a * 0.6 + far.a * 0.3;
        rgb += near.rgb * near.a + far.rgb * far.a;
    }
    let glow = a / 8.2;
    let tint = rgb / max(max(rgb.r, max(rgb.g, rgb.b)), 1e-3);
    return tint * glow;
}

// Whether a figure is frontmost there (see the material target's alpha).
fn is_figure(uv: vec2<f32>) -> bool {
    let a = textureSampleLevel(material, pixel, uv, 0.0).a;
    return a > 0.15 && a < 0.9;
}

fn glow_at(uv: vec2<f32>) -> f32 {
    return dot(textureSampleLevel(bloom, lin, uv, 0.0).rgb, vec3(0.2126, 0.7152, 0.0722));
}

// How much of the glow lands on a figure's pixel. Where the glow comes from
// is read off the glow itself: brighter to one side, that's where its source
// is; the same all round, it's behind him. From a side it fades across him,
// from his edge facing the source inwards.
fn figure_glow(uv: vec2<f32>) -> f32 {
    let px = vec2(1.0 / 640.0, 1.0 / 360.0);
    let around = 26.0;
    let right = glow_at(uv + vec2(around, 0.0) * px);
    let left = glow_at(uv - vec2(around, 0.0) * px);
    let down = glow_at(uv + vec2(0.0, around) * px);
    let up = glow_at(uv - vec2(0.0, around) * px);
    let slope = vec2(right - left, down - up) / max(right + left + down + up, 1e-4) * 2.0;
    let steep = length(slope);
    if steep < 1e-3 {
        return post.figure.x;
    }
    let toward = slope / steep;
    // How deep inside him the pixel is, seen from the source.
    let steps = 12;
    var depth = 1.0;
    for (var i = 1; i <= steps; i++) {
        let part = f32(i) / f32(steps);
        if !is_figure(uv + toward * part * post.figure.z * px) {
            depth = part;
            break;
        }
    }
    let facing = (1.0 - smoothstep(0.0, 1.0, depth)) * smoothstep(0.08, 0.5, steep);
    return mix(post.figure.x, post.figure.y, facing);
}

// Horizontal streaks: the bloom smeared sideways, fading with distance.
fn streaks(uv: vec2<f32>) -> vec3<f32> {
    var sum = vec3(0.0);
    for (var i = 1; i <= 18; i++) {
        let o = vec2(f32(i) * 0.014, 0.0);
        let w = exp(-f32(i) * 0.16);
        sum += (textureSample(bloom, lin, uv + o).rgb + textureSample(bloom, lin, uv - o).rgb) * w;
    }
    return sum * 0.16;
}

fn dirt_hash(p: vec2<f32>) -> f32 {
    return fract(sin(dot(p, vec2(127.1, 311.7))) * 43758.5453);
}

fn dirt_noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    return mix(
        mix(dirt_hash(i), dirt_hash(i + vec2(1.0, 0.0)), u.x),
        mix(dirt_hash(i + vec2(0.0, 1.0)), dirt_hash(i + vec2(1.0, 1.0)), u.x),
        u.y,
    );
}

// Smudges on the lens, 0 to 1: soft blotches and a few rings, fixed to the
// screen.
fn lens_dirt(uv: vec2<f32>) -> f32 {
    let p = uv * vec2(16.0 / 9.0, 1.0);
    let blotch = smoothstep(0.55, 0.9, dirt_noise(p * 3.0) * 0.6 + dirt_noise(p * 7.0) * 0.4);
    let spots = smoothstep(0.82, 0.95, dirt_noise(p * 14.0));
    return blotch * 0.7 + spots * 0.5;
}

// The world drawn smaller than the window, made to fill it: Catmull-Rom in
// five bilinear reads, which keeps edges crisp where bilinear blurs them,
// held between the four nearest texels so that bright edges don't ring.
fn upscaled(uv: vec2<f32>, size: vec2<f32>) -> vec3<f32> {
    let at = uv * size;
    let centre = floor(at - 0.5) + 0.5;
    let f = at - centre;
    let w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    let w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    let w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    let w3 = f * f * (-0.5 + 0.5 * f);
    let w12 = w1 + w2;
    let p0 = (centre - 1.0) / size;
    let p3 = (centre + 2.0) / size;
    let p12 = (centre + w2 / w12) / size;
    var sum = vec4(textureSample(world, lin, p12).rgb, 1.0) * (w12.x * w12.y);
    sum += vec4(textureSample(world, lin, vec2(p12.x, p0.y)).rgb, 1.0) * (w12.x * w0.y);
    sum += vec4(textureSample(world, lin, vec2(p0.x, p12.y)).rgb, 1.0) * (w0.x * w12.y);
    sum += vec4(textureSample(world, lin, vec2(p3.x, p12.y)).rgb, 1.0) * (w3.x * w12.y);
    sum += vec4(textureSample(world, lin, vec2(p12.x, p3.y)).rgb, 1.0) * (w12.x * w3.y);
    let a = textureSample(world, pixel, centre / size).rgb;
    let b = textureSample(world, pixel, (centre + vec2(1.0, 0.0)) / size).rgb;
    let c = textureSample(world, pixel, (centre + vec2(0.0, 1.0)) / size).rgb;
    let d = textureSample(world, pixel, (centre + 1.0) / size).rgb;
    return clamp(sum.rgb / sum.w, min(min(a, b), min(c, d)), max(max(a, b), max(c, d)));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    var uv = in.uv;
    let rolled = post.roll.z > 0.0;
    if rolled {
        uv = roll(uv);
    }
    if post.effects.w > 0.5 {
        uv = distort(uv);
    }
    // Turned, the art is sampled smoothly: nearest texels would crawl.
    var world_rgb = select(
        textureSample(world, pixel, uv).rgb,
        textureSample(world, lin, uv).rgb,
        rolled,
    );
    if post.time.y > 0.5 {
        world_rgb = upscaled(uv, vec2<f32>(textureDimensions(world)));
    }
    if post.effects.x > 0.0 {
        // Red stays, green and blue are pulled in towards the centre,
        // more further out (URP's).
        let coords = 2.0 * uv - 1.0;
        let shift = -coords * dot(coords, coords) * post.effects.x * 0.05;
        world_rgb.g = textureSample(world, pixel, uv + shift * 0.5).g;
        world_rgb.b = textureSample(world, pixel, uv + shift).b;
    }
    let lt = textureSample(light, lin, uv);
    var c = world_rgb * lt.rgb;
    if post.lens.z > 0.0 {
        // Light wrap: rim lights' glow over the art and just past it.
        c += wrap_glow(uv) * post.lens.z;
    }
    let glow = textureSample(bloom, lin, uv).rgb;
    var spill = glow * post.bloom.x * post.bloom_tint.rgb;
    if post.lens.x > 0.0 {
        spill += streaks(uv) * post.lens.x * post.streak_tint.rgb;
    }
    if post.lens.y > 0.0 {
        spill += glow * lens_dirt(in.uv) * post.lens.y;
    }
    spill += textureSample(shafts, lin, uv).rgb * post.shaft.z;
    if post.figure.w > 0.5 && is_figure(uv) {
        spill *= figure_glow(uv);
    }
    c += spill;
    if post.effects.z > 0.5 {
        let b = post.balance;
        c = max(vec3(dot(b[0].xyz, c), dot(b[1].xyz, c), dot(b[2].xyz, c)), vec3(0.0));
    }
    c = tonemap(c * post.bloom.w);

    // Grade: lift the shadows, tint the highlights, then saturation and
    // contrast around mid grey.
    c = c * post.gain.rgb + post.lift.rgb * (1.0 - c);
    let luma = dot(c, vec3(0.2126, 0.7152, 0.0722));
    c = mix(vec3(luma), c, post.grade.x);
    c = max((c - 0.18) * post.grade.y + 0.18, vec3(0.0));

    // Vignette: darken towards the corners to frame the action.
    let d = (in.uv - vec2(0.5)) * vec2(1.0, 0.8);
    c *= 1.0 - smoothstep(0.3, 0.75, length(d)) * post.grade.z;

    let n = hash(in.uv * 1000.0 + post.time.x) - 0.5;
    c += n * post.grade.w;
    return vec4(c, 1.0);
}
"#;

/// A fog volume: drifting value-noise wisps, feathered at the edges, either
/// dithered per world pixel or smooth, and bent by the frame's stirs.
pub const FOG: &str = r#"
const VIEW: vec2<f32> = vec2<f32>(640.0, 360.0);
const MAX_STIRS: u32 = 24u;

struct Stirs {
    count: vec4<u32>,
    at: array<vec4<f32>, 24>,
    shove: array<vec4<f32>, 24>,
};

@group(0) @binding(0) var<uniform> stirs: Stirs;

struct Fog {
    @location(0) pos: vec2<f32>,
    @location(1) size: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) shape: vec4<f32>,
    @location(4) motion: vec4<f32>,
    @location(5) style: vec4<f32>,
    @location(6) extent: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) shape: vec4<f32>,
    @location(3) motion: vec4<f32>,
    @location(4) size: vec2<f32>,
    @location(5) style: vec4<f32>,
    @location(6) origin: vec2<f32>,
    @location(7) extent: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) i: u32, f: Fog) -> VsOut {
    var corners = array<vec2<f32>, 6>(
        vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(0.0, 1.0),
        vec2(0.0, 1.0), vec2(1.0, 0.0), vec2(1.0, 1.0),
    );
    let c = corners[i];
    // Slanted: the whole volume is sheared down by `slope` per pixel right.
    let sheared = c * f.size + vec2(0.0, c.x * f.size.x * f.style.z);
    let ndc = (f.pos + sheared) / VIEW * 2.0 - 1.0;
    var out: VsOut;
    out.clip = vec4(ndc.x, -ndc.y, 0.0, 1.0);
    out.local = c * f.size;
    out.color = f.color;
    out.shape = f.shape;
    out.motion = f.motion;
    out.size = f.size;
    out.style = f.style;
    out.origin = f.pos;
    out.extent = f.extent;
    return out;
}

fn hash(p: vec2<f32>) -> f32 {
    let q = fract(p * vec2(123.34, 456.21));
    let r = q + dot(q, q + 45.32);
    return fract(r.x * r.y);
}

fn noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = hash(i);
    let b = hash(i + vec2(1.0, 0.0));
    let c = hash(i + vec2(0.0, 1.0));
    let d = hash(i + vec2(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

fn fbm(p: vec2<f32>, octaves: i32) -> f32 {
    var sum = 0.0;
    var amp = 0.5;
    var q = p;
    for (var i = 0; i < octaves; i += 1) {
        sum += noise(q) * amp;
        q = q * 2.03 + vec2(17.1, 9.7);
        amp *= 0.5;
    }
    return sum;
}

// 4x4 ordered dither, 0..1.
fn bayer(p: vec2<f32>) -> f32 {
    let x = u32(p.x) % 4u;
    let y = u32(p.y) % 4u;
    var m = array<f32, 16>(
        0.0, 8.0, 2.0, 10.0,
        12.0, 4.0, 14.0, 6.0,
        3.0, 11.0, 1.0, 9.0,
        15.0, 7.0, 13.0, 5.0,
    );
    return (m[y * 4u + x] + 0.5) / 16.0;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let volumetric = in.style.x > 0.5;
    let response = in.style.y;
    // Pixel fog snaps to the world pixel so it shares the art's grid;
    // volumetric fog keeps every screen pixel.
    var px = in.local;
    if !volumetric {
        px = floor(in.local) + 0.5;
    }
    let world = in.origin + px + vec2(0.0, px.x * in.style.z);

    // Stirs bend the field the noise is read from, and thin it out.
    var bend = vec2(0.0);
    var parted = 0.0;
    if response > 0.0 {
        for (var i = 0u; i < min(stirs.count.x, MAX_STIRS); i += 1u) {
            let at = stirs.at[i];
            let shove = stirs.shove[i];
            let d = world - at.xy;
            let dist = length(d);
            let k = exp(-(dist * dist) / (at.z * at.z));
            let dir = d / max(dist, 0.001);
            let around = vec2(-dir.y, dir.x);
            // Read the noise from where the fog came from: pushed out from
            // the centre, along the shove, and round the swirl.
            bend += (dir * at.w * at.z * 0.6 + shove.xy + around * shove.z) * k;
            parted += at.w * k;
        }
        bend *= response;
        parted = clamp(parted * response, 0.0, 0.95);
    }

    let density = in.shape.x;
    let scale = in.shape.y;
    let drift = in.shape.zw;
    let time = in.motion.x;
    let seed = in.motion.y;
    let p = (px + in.extent.zw - bend) / scale + vec2(seed * 7.3, seed * 3.1);
    let moved = drift * time / scale;
    let octaves = select(4, 5, volumetric);
    // Two layers sliding at different speeds churn the wisps as they go.
    let warp = fbm(p * 0.6 - moved * 0.35 + vec2(time * 0.03, 0.0), octaves);
    let n = fbm(p - moved + vec2(warp * 1.6, warp * 0.6), octaves);
    var wisps = smoothstep(0.36, 0.74, n);
    if volumetric {
        // Softer edges than the pixel style's, so it reads as air.
        wisps = smoothstep(0.26, 0.8, n);
    }

    // Feather the top and bottom by their share of the height, and the sides.
    let v = px.y / in.size.y;
    let top = select(1.0, smoothstep(0.0, in.motion.z, v), in.motion.z > 0.0);
    let bottom = select(1.0, smoothstep(0.0, in.motion.w, 1.0 - v), in.motion.w > 0.0);
    let h = px.x / in.size.x;
    let left = select(1.0, smoothstep(0.0, in.extent.x, h), in.extent.x > 0.0);
    let right = select(1.0, smoothstep(0.0, in.extent.y, 1.0 - h), in.extent.y > 0.0);
    let sides = left * right;
    let a = density * wisps * top * bottom * sides * (1.0 - parted);

    if volumetric {
        if a <= 0.002 {
            discard;
        }
        // Thick cores shadow themselves; thin edges catch more light.
        let shade = mix(1.2, 0.78, wisps);
        return vec4(in.color.rgb * shade, a * in.color.a);
    }
    // Quantise to a few steps of opacity, dithered between them.
    let steps = 6.0;
    let level = floor(a * steps + bayer(px)) / steps;
    if level <= 0.0 {
        discard;
    }
    return vec4(in.color.rgb, level * in.color.a);
}
"#;

/// A body of water: the world behind it bent by ripples and tinted with
/// depth, the world above it mirrored near the surface, drifting caustics
/// and a bright line along the surface. Reads the frame drawn so far by
/// texel, so it must be drawn from a copy of the target.
pub const WATER: &str = r#"
const VIEW: vec2<f32> = vec2<f32>(640.0, 360.0);

@group(0) @binding(0) var grab: texture_2d<f32>;
@group(0) @binding(1) var heights: texture_2d<f32>;

struct Water {
    @location(0) pos: vec2<f32>,
    @location(1) size: vec2<f32>,
    @location(2) info: vec4<f32>,
    @location(3) shallow: vec4<f32>,
    @location(4) deep: vec4<f32>,
    @location(5) highlight: vec4<f32>,
    @location(6) optics: vec4<f32>,
    @location(7) motion: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    // From the resting surface's left end, in view units; y down.
    @location(0) local: vec2<f32>,
    @location(1) @interpolate(flat) origin: vec2<f32>,
    @location(2) @interpolate(flat) size: vec2<f32>,
    @location(3) @interpolate(flat) info: vec4<f32>,
    @location(4) @interpolate(flat) shallow: vec4<f32>,
    @location(5) @interpolate(flat) deep: vec4<f32>,
    @location(6) @interpolate(flat) highlight: vec4<f32>,
    @location(7) @interpolate(flat) optics: vec4<f32>,
    @location(8) @interpolate(flat) motion: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) i: u32, w: Water) -> VsOut {
    var corners = array<vec2<f32>, 6>(
        vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(0.0, 1.0),
        vec2(0.0, 1.0), vec2(1.0, 0.0), vec2(1.0, 1.0),
    );
    let c = corners[i];
    let margin = w.info.w;
    let local = vec2(c.x * w.size.x, -margin + c.y * (w.size.y + margin));
    let ndc = (w.pos + local) / VIEW * 2.0 - 1.0;
    var out: VsOut;
    out.clip = vec4(ndc.x, -ndc.y, 0.0, 1.0);
    out.local = local;
    out.origin = w.pos;
    out.size = w.size;
    out.info = w.info;
    out.shallow = w.shallow;
    out.deep = w.deep;
    out.highlight = w.highlight;
    out.optics = w.optics;
    out.motion = w.motion;
    return out;
}

// The simulated surface at `x` view units along a body `w` wide.
fn height(row: i32, count: i32, x: f32, w: f32) -> f32 {
    if count <= 1 {
        return textureLoad(heights, vec2<i32>(0, row), 0).r;
    }
    let f = clamp(x / max(w, 0.001), 0.0, 1.0) * f32(count - 1);
    let i0 = i32(floor(f));
    let i1 = min(i0 + 1, count - 1);
    let a = textureLoad(heights, vec2<i32>(i0, row), 0).r;
    let b = textureLoad(heights, vec2<i32>(i1, row), 0).r;
    return mix(a, b, fract(f));
}

// The ambient swell at world pixel `x` along the body, -1..1.
fn swell(x: f32, t: f32) -> f32 {
    return sin(x * 0.045 + t * 1.3) * 0.55 + sin(x * 0.11 - t * 2.1) * 0.3
        + sin(x * 0.23 + t * 3.3) * 0.15;
}

// The world drawn so far at a point in view units, clamped to the frame.
fn fetch(p: vec2<f32>) -> vec3<f32> {
    let dims = vec2<f32>(textureDimensions(grab));
    let t = clamp(p * dims / VIEW, vec2(0.0), dims - 1.0);
    return textureLoad(grab, vec2<i32>(t), 0).rgb;
}

fn hash(p: vec2<f32>) -> f32 {
    let q = fract(p * vec2(123.34, 456.21));
    let r = q + dot(q, q + 45.32);
    return fract(r.x * r.y);
}

fn noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = hash(i);
    let b = hash(i + vec2(1.0, 0.0));
    let c = hash(i + vec2(0.0, 1.0));
    let d = hash(i + vec2(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

// 4x4 ordered dither, 0..1.
fn bayer(p: vec2<f32>) -> f32 {
    let x = u32(abs(p.x)) % 4u;
    let y = u32(abs(p.y)) % 4u;
    var m = array<f32, 16>(
        0.0, 8.0, 2.0, 10.0,
        12.0, 4.0, 14.0, 6.0,
        3.0, 11.0, 1.0, 9.0,
        15.0, 7.0, 13.0, 5.0,
    );
    return (m[y * 4u + x] + 0.5) / 16.0;
}

// `v` (0..1) in `steps` dithered levels when pixel snapping.
fn levels(v: f32, steps: f32, cell: vec2<f32>, pixel: bool) -> f32 {
    if !pixel {
        return v;
    }
    return clamp(floor(v * steps + bayer(cell)) / steps, 0.0, 1.0);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let s = in.info.z;
    let row = i32(in.info.x);
    let count = i32(in.info.y);
    let pixel = in.motion.w > 0.5;
    let t = in.motion.z;
    var p = in.local;
    if pixel {
        p = (floor(p / s) + 0.5) * s;
    }
    let cell = floor(p / s);
    // World pixels along the body, and the surface over this column.
    let wx = p.x / s;
    let surf = height(row, count, p.x, in.size.x) + swell(wx, t) * in.motion.y * s;
    if p.y < surf {
        discard;
    }
    // World pixels under the surface.
    let d = (p.y - surf) / s;
    let screen = in.origin + p;

    // What's behind the water, bent sideways by the ripples.
    let wob = sin(wx * 0.19 + d * 0.42 - t * 2.6) * 0.65 + sin(wx * 0.071 + t * 1.9 + d * 0.13) * 0.35;
    let bend = in.optics.w * smoothstep(0.0, 4.0, d) * wob;
    let behind = fetch(screen + vec2(bend * s, 0.0));
    var col = behind * mix(vec3(1.0), in.shallow.rgb, in.shallow.a);
    let deepness = levels(clamp(d / in.optics.x, 0.0, 1.0), 6.0, cell, pixel);
    col = mix(col, in.deep.rgb, in.deep.a * deepness);

    // Caustics: bright ridges where two drifting noise fields cross.
    // Strongest just under the surface, where the light comes in.
    let cp = vec2(wx * 0.05, d * 0.08);
    let c1 = noise(cp + vec2(t * 0.3, t * 0.17));
    let c2 = noise(cp * 1.6 + vec2(7.3 - t * 0.23, 3.1 + t * 0.27));
    let ridge = pow(1.0 - abs(c1 - c2), 24.0);
    let light_in = smoothstep(1.0, 4.0, d) * exp(-d / (in.optics.x * 0.3));
    let caustic = levels(ridge * light_in, 3.0, cell, pixel);
    col += in.highlight.rgb * caustic * in.motion.x * 0.3;

    // The world above, mirrored about the moving surface and rippled.
    let rip = sin(d * 0.9 - t * 3.4 + wx * 0.06) * min(d * 0.09, 2.0) + wob * in.optics.w * 0.5;
    let mirror = vec2(screen.x + rip * s, in.origin.y + 2.0 * surf - p.y);
    var shine = in.optics.y * (1.0 - smoothstep(0.0, in.optics.z, d));
    // Nothing to mirror past the top of the frame.
    shine *= smoothstep(0.0, 6.0 * s, mirror.y);
    shine = levels(shine, 5.0, cell, pixel);
    let above = fetch(mirror) * mix(vec3(1.0), in.shallow.rgb, in.shallow.a * 0.5);
    col = mix(col, above, shine);

    // A bright lip along the surface, and glints where it's steep.
    let slope = (height(row, count, p.x + s, in.size.x) - height(row, count, p.x - s, in.size.x)) / (2.0 * s);
    var lip = 1.0 - step(1.0, d);
    if !pixel {
        lip = 1.0 - smoothstep(0.6, 1.6, d);
    }
    let glint = (1.0 - step(2.0, d)) * clamp(abs(slope) * 1.5, 0.0, 1.0);
    col = mix(col, in.highlight.rgb, in.highlight.a * max(lip, glint * 0.6));
    // Sparse twinkles just under the surface.
    let twinkle = hash(vec2(cell.x, floor(d)) + floor(t * 5.0));
    if twinkle > 0.996 && d < 7.0 && d >= 1.0 {
        col += in.highlight.rgb * 0.5;
    }
    return vec4(col, 1.0);
}
"#;

pub const MESH: &str = r#"
// Forward shading for meshes: URP-style Lit (metallic workflow, GGX
// specular) and Unlit, in the HDR world's linear light.
const PI: f32 = 3.14159265;
const MAX_CAMERAS: u32 = 16u;

struct Camera {
    view_projection: mat4x4<f32>,
    eye: vec4<f32>,
};

struct Light {
    position: vec4<f32>,   // xyz, range
    color: vec4<f32>,      // linear * intensity
    direction: vec4<f32>,  // spot direction, w = 1 for a spot
    cone: vec4<f32>,       // cos outer, cos inner
};

// A reflection probe: its six faces are layers `slot * 6 ..` of the probe
// texture. Surfaces inside its box reflect it instead of the environment.
struct Probe {
    centre: vec4<f32>,   // xyz, intensity
    extents: vec4<f32>,  // half size xyz, 1 for box projection
    params: vec4<f32>,   // blend distance, mip levels, slot, 1 if captured
};

struct Frame {
    cameras: array<Camera, 16>,
    to_sun: vec4<f32>,
    sun_color: vec4<f32>,
    ambient: vec4<f32>,
    counts: vec4<u32>,
    shadow_view_projection: array<mat4x4<f32>, 4>,
    shadow_splits: vec4<f32>,
    shadow_texels: vec4<f32>,
    shadow_eye: vec4<f32>,
    shadow_ahead: vec4<f32>,
    shadow: vec4<f32>,       // on, strength, texel (uv), cascades
    shadow_bias: vec4<f32>,  // normal bias, depth bias (texels)
    env_sky: vec4<f32>,
    env_horizon: vec4<f32>,
    env_ground: vec4<f32>,
    env: vec4<f32>,          // on, reflections, cos(sun disc radius), panorama
    env_panorama: vec4<f32>, // mip levels, intensity
    fog_color: vec4<f32>,    // linear colour, mode (0 none, 1 linear, 2 exp, 3 exp2)
    fog: vec4<f32>,          // start, end, density
    sky_inverse: mat4x4<f32>,
    sky_eye: vec4<f32>,
    spot_shadow_view_projection: array<mat4x4<f32>, 16>,
    probes: array<Probe, 4>,
    cluster: vec4<f32>,      // target width, height (pixels), 1 if clustered
    cluster_axis: vec4<f32>, // the main camera's forward
    sky_sun: vec4<f32>,      // towards the sun's disc, 1 for a day-night sky
    sky_moon: vec4<f32>,     // towards the moon, its brightness
    sky_glow: vec4<f32>,     // the sun's glow (linear), stars' brightness
    clouds: vec4<f32>,       // coverage, density, height, 1 / scale
    clouds_move: vec4<f32>,  // drift x, drift z, shadow strength, seconds
    cloud_color: vec4<f32>,  // linear tint, 1 with clouds
    clouds_shape: vec4<f32>, // thickness, type, 1 when volumetric
    height_fog: vec4<f32>,       // density at its height, height, falloff, 1 with it
    height_fog_color: vec4<f32>, // linear colour, anisotropy
    height_fog_range: vec4<f32>, // where it starts along the ray, the sky's distance
};
@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var shadow_map: texture_depth_2d_array;
@group(0) @binding(2) var shadow_sampler: sampler_comparison;
@group(0) @binding(3) var spot_shadow_map: texture_depth_2d_array;
@group(0) @binding(4) var panorama: texture_2d<f32>;
@group(0) @binding(5) var panorama_sampler: sampler;
@group(0) @binding(6) var probe_faces: texture_2d_array<f32>;
@group(0) @binding(7) var probe_sampler: sampler;
@group(0) @binding(8) var<storage, read> joints: array<mat4x4<f32>>;
// This frame's 3D lights, and each instance's own: up to 8 indices plus
// one (0 is none), two 16-bit ones to a u32.
@group(0) @binding(9) var<storage, read> lights: array<Light>;
@group(0) @binding(10) var<storage, read> instance_lights: array<vec4<u32>>;
// The main camera's view in 16 x 9 tiles by 32 depth slices (Forward+):
// each cluster's (offset, count) into the list of its lights.
@group(0) @binding(11) var<storage, read> clusters: array<vec2<u32>>;
@group(0) @binding(12) var<storage, read> cluster_lights: array<u32>;
// The scene's wind and what bends foliage (see WIND, added to this shader).
@group(0) @binding(13) var<uniform> wind: Wind;
// Each swaying plant's pivot and motion (see `Sway`, in WIND).
@group(0) @binding(18) var<storage, read> sways: array<Sway>;
// Volumetric clouds' noise (clouds.rs): where clouds are and their kind
// (weather), their 3D shape, and the detail that erodes it.
@group(0) @binding(14) var cloud_weather: texture_2d<f32>;
@group(0) @binding(15) var cloud_shape: texture_3d<f32>;
@group(0) @binding(16) var cloud_detail: texture_3d<f32>;
@group(0) @binding(17) var cloud_sampler: sampler;
const CLUSTER_NEAR: f32 = 0.05;
const CLUSTER_FAR: f32 = 2000.0;

// What a reflection probe's capture is seen from (group 2, capture passes
// only).
struct Capture {
    view_projection: mat4x4<f32>,
    inverse: mat4x4<f32>,
    eye: vec4<f32>,
};
@group(2) @binding(0) var<uniform> capture: Capture;

// The environment panorama seen along `dir` (normalised), blurred to mip
// level `lod`. Equirectangular: straight ahead (-z) in the middle, up at
// the top.
fn panorama_at(dir: vec3<f32>, lod: f32) -> vec3<f32> {
    let u = atan2(dir.x, -dir.z) / (2.0 * PI) + 0.5;
    let v = acos(clamp(dir.y, -1.0, 1.0)) / PI;
    return textureSampleLevel(panorama, panorama_sampler, vec2(u, v), lod).rgb * frame.env_panorama.y;
}

fn has_panorama() -> bool {
    return frame.env.w > 0.5;
}

struct Material {
    base_color: vec4<f32>,
    emission: vec4<f32>,
    params: vec4<f32>,  // metallic, smoothness, alpha clip, unlit
    uv: vec4<f32>,      // tiling, offset
    normal: vec4<f32>,  // strength, has a normal map
    maps: vec4<f32>,    // has a metallic map, glTF channels, occlusion strength
};
@group(1) @binding(0) var<uniform> material: Material;
@group(1) @binding(1) var base_map: texture_2d<f32>;
@group(1) @binding(2) var normal_map: texture_2d<f32>;
@group(1) @binding(3) var material_sampler: sampler;
@group(1) @binding(4) var metallic_map: texture_2d<f32>;
@group(1) @binding(5) var occlusion_map: texture_2d<f32>;
@group(1) @binding(6) var emission_map: texture_2d<f32>;

struct Vertex {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) tangent: vec4<f32>,
    @location(4) color: vec4<f32>,
    @location(13) joint_ids: vec4<u32>,
    @location(14) weights: vec4<f32>,
};

struct Instance {
    @location(5) model0: vec4<f32>,
    @location(6) model1: vec4<f32>,
    @location(7) model2: vec4<f32>,
    @location(8) model3: vec4<f32>,
    @location(9) normal0: vec4<f32>,
    @location(10) normal1: vec4<f32>,
    @location(11) normal2: vec4<f32>,
    @location(12) tint: vec4<f32>,
    @location(15) skin: vec4<f32>,
};

struct VsOut {
    // Invariant: a cut-out's depth prepass and its shading must place every
    // vertex identically, as the shading only draws where depth is equal.
    @builtin(position) @invariant clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) tangent: vec4<f32>,
    @location(3) uv: vec2<f32>,
    @location(4) color: vec4<f32>,
    @location(5) @interpolate(flat) camera: u32,
    @location(6) @interpolate(flat) receives: f32,
    // Where it's seen from, and 1 while capturing a reflection probe.
    @location(7) @interpolate(flat) eye: vec3<f32>,
    @location(8) @interpolate(flat) probing: f32,
    @location(9) @interpolate(flat) lights: vec4<u32>,
};

// The instance's own lights, if it has a list (past the most instances
// that do, it has none).
fn lights_of(n: u32) -> vec4<u32> {
    if n < arrayLength(&instance_lights) {
        return instance_lights[n];
    }
    return vec4(0u);
}

@vertex
fn vs_main(v: Vertex, i: Instance, @builtin(instance_index) n: u32) -> VsOut {
    var out = place(v, i);
    out.lights = lights_of(u32(i.skin.w));
    return out;
}

// A vertex placed in the world and seen by its instance's camera.
// A skinned vertex's joints' matrices, weighted.
fn skin_matrix(start: u32, ids: vec4<u32>, w: vec4<f32>) -> mat4x4<f32> {
    return joints[start + ids.x] * w.x + joints[start + ids.y] * w.y
        + joints[start + ids.z] * w.z + joints[start + ids.w] * w.w;
}

fn place(v: Vertex, i: Instance) -> VsOut {
    let model = mat4x4<f32>(i.model0, i.model1, i.model2, i.model3);
    let normal = mat3x3<f32>(i.normal0.xyz, i.normal1.xyz, i.normal2.xyz);
    let camera = min(u32(i.normal0.w), MAX_CAMERAS - 1u);
    var position = v.position;
    var vertex_normal = v.normal;
    var vertex_tangent = v.tangent.xyz;
    if i.skin.x >= 0.0 {
        let s = skin_matrix(u32(i.skin.x), v.joint_ids, v.weights);
        let s3 = mat3x3<f32>(s[0].xyz, s[1].xyz, s[2].xyz);
        position = (s * vec4(position, 1.0)).xyz;
        vertex_normal = s3 * vertex_normal;
        vertex_tangent = s3 * vertex_tangent;
    }
    var world = model * vec4(position, 1.0);
    if i.skin.y != 0.0 || i.skin.z > 0.0 {
        // Sways in the wind and parts round what pushes through it.
        world = sway(position, world, model, i.skin, v.color, 1.0);
    }
    var out: VsOut;
    out.clip = frame.cameras[camera].view_projection * world;
    out.world = world.xyz;
    out.normal = normal * vertex_normal;
    out.tangent = vec4((model * vec4(vertex_tangent, 0.0)).xyz, v.tangent.w);
    out.uv = v.uv;
    out.color = v.color * i.tint;
    out.camera = camera;
    out.receives = i.normal2.w;
    out.eye = frame.cameras[camera].eye.xyz;
    out.probing = 0.0;
    return out;
}

// The same, seen from a reflection probe's face.
@vertex
fn vs_capture(v: Vertex, i: Instance, @builtin(instance_index) n: u32) -> VsOut {
    var out = place(v, i);
    out.lights = lights_of(u32(i.skin.w));
    out.clip = capture.view_projection * vec4(out.world, 1.0);
    out.eye = capture.eye.xyz;
    out.probing = 1.0;
    return out;
}

// How lit `world` is in one cascade's shadow map: 1 lit, 0 in shadow, 3x3
// filtered; -1 if it's outside that cascade.
fn cascade_visibility(cascade: u32, world: vec3<f32>, n: vec3<f32>) -> f32 {
    let texel = frame.shadow_texels[cascade];
    let p = world + n * frame.shadow_bias.x * texel + frame.to_sun.xyz * frame.shadow_bias.y * texel;
    let clip = frame.shadow_view_projection[cascade] * vec4(p, 1.0);
    let ndc = clip.xyz / clip.w;
    let uv = vec2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    if any(uv < vec2(0.0)) || any(uv > vec2(1.0)) || ndc.z > 1.0 || ndc.z < 0.0 {
        return -1.0;
    }
    var lit = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let at = uv + vec2(f32(x), f32(y)) * frame.shadow.z;
            lit += textureSampleCompareLevel(shadow_map, shadow_sampler, at, i32(cascade), ndc.z);
        }
    }
    return lit / 9.0;
}

// How much of light `light` reaches `world` through its shadow maps: 1 lit,
// 0 in shadow, 3x3 filtered. A spot's map is `cone.z - 1`; a point light's
// six (+x, -x, +y, -y, +z, -z) start there, and the face is picked by the
// way `world` lies from it.
fn spot_visibility(light: Light, world: vec3<f32>, n: vec3<f32>) -> f32 {
    var map = i32(light.cone.z) - 1;
    if light.direction.w < 0.5 {
        let d = world - light.position.xyz;
        let a = abs(d);
        var face = 0;
        if a.x >= a.y && a.x >= a.z {
            face = select(1, 0, d.x > 0.0);
        } else if a.y >= a.z {
            face = select(3, 2, d.y > 0.0);
        } else {
            face = select(5, 4, d.z > 0.0);
        }
        map += face;
    }
    // A texel grows with distance from the light: push out by about one.
    let distance = length(world - light.position.xyz);
    let p = world + n * light.cone.w * distance * 1.5;
    let clip = frame.spot_shadow_view_projection[map] * vec4(p, 1.0);
    if clip.w <= 0.0 {
        return 1.0;
    }
    let ndc = clip.xyz / clip.w;
    let uv = vec2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    if any(uv < vec2(0.0)) || any(uv > vec2(1.0)) || ndc.z > 1.0 {
        return 1.0;
    }
    let texel = 1.0 / 1024.0;
    var lit = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let at = uv + vec2(f32(x), f32(y)) * texel;
            lit += textureSampleCompareLevel(spot_shadow_map, shadow_sampler, at, map, ndc.z);
        }
    }
    return lit / 9.0;
}

// One unfiltered tap of `spot_visibility`, for fog and water: lit 1, in
// shadow 0. Pushed towards the light by about two texels instead of
// along a surface's normal (fog has none).
fn light_shadow_tap(light: Light, world: vec3<f32>) -> f32 {
    var map = i32(light.cone.z) - 1;
    let d = world - light.position.xyz;
    if light.direction.w < 0.5 {
        let a = abs(d);
        var face = 0;
        if a.x >= a.y && a.x >= a.z {
            face = select(1, 0, d.x > 0.0);
        } else if a.y >= a.z {
            face = select(3, 2, d.y > 0.0);
        } else {
            face = select(5, 4, d.z > 0.0);
        }
        map += face;
    }
    let distance = length(d);
    let p = world - d / max(distance, 1e-4) * light.cone.w * distance * 2.0;
    let clip = frame.spot_shadow_view_projection[map] * vec4(p, 1.0);
    if clip.w <= 0.0 {
        return 1.0;
    }
    let ndc = clip.xyz / clip.w;
    let uv = vec2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    if any(uv < vec2(0.0)) || any(uv > vec2(1.0)) || ndc.z > 1.0 {
        return 1.0;
    }
    return textureSampleCompareLevel(spot_shadow_map, shadow_sampler, uv, map, ndc.z);
}

// A point or spot light's falloff towards `p` (URP's, windowed to 0 at its
// range, and its cone): what its colour is times there. `to_light` is
// from `p` to the light; `near` keeps it finite right at the light.
fn lamp_falloff(light: Light, to_light: vec3<f32>, near: f32) -> f32 {
    let d2 = max(dot(to_light, to_light), near);
    let r2 = light.position.w * light.position.w;
    let window = clamp(1.0 - (d2 / r2) * (d2 / r2), 0.0, 1.0);
    var attenuation = window * window / d2;
    if light.direction.w > 0.5 {
        let c = dot(-to_light * inverseSqrt(d2), light.direction.xyz);
        attenuation *= smoothstep(light.cone.x, light.cone.y, c);
    }
    return attenuation;
}

// Taps along the ray `lamp_inscatter` takes for each light.
const LAMP_TAPS: i32 = 4;

// What a point or spot light scatters towards the eye along the ray from
// `eye` along `dir` (normalised) between `t0` and `t1`, in a medium of
// unit density (`height` 1: the height fog's density instead), unshadowed:
// its falloff and phase integrated along the ray. The inverse square is
// integrated exactly, by the angle the light is seen at; the cone, the
// range's window, the phase and the density are averaged over taps evenly
// spread in that angle, so they bunch up where the light is brightest.
fn lamp_inscatter(light: Light, eye: vec3<f32>, dir: vec3<f32>, t0: f32, t1: f32, g: f32, height: f32, jitter: f32) -> vec3<f32> {
    let range = light.position.w;
    let to = light.position.xyz - eye;
    let tc = dot(to, dir);
    let h2 = max(dot(to, to) - tc * tc, 0.0);
    if h2 >= range * range {
        return vec3(0.0);
    }
    let half = sqrt(range * range - h2);
    let a = max(t0, tc - half);
    let b = min(t1, tc + half);
    if b <= a {
        return vec3(0.0);
    }
    // Not closer than this to its middle, so a ray through it stays finite.
    let h = max(sqrt(h2), 0.3);
    let th0 = atan((a - tc) / h);
    let th1 = atan((b - tc) / h);
    let r2 = range * range;
    var sum = 0.0;
    for (var i = 0; i < LAMP_TAPS; i++) {
        let th = mix(th0, th1, (f32(i) + jitter) / f32(LAMP_TAPS));
        let p = eye + dir * (tc + h * tan(th));
        let tl = light.position.xyz - p;
        let d2 = max(dot(tl, tl), h * h);
        let l = tl * inverseSqrt(d2);
        let window = clamp(1.0 - (d2 / r2) * (d2 / r2), 0.0, 1.0);
        var w = window * window * phase_hg4pi(dot(dir, l), g);
        if light.direction.w > 0.5 {
            w *= smoothstep(light.cone.x, light.cone.y, dot(-l, light.direction.xyz));
        }
        if height > 0.5 {
            w *= frame.height_fog.x * exp(-frame.height_fog.z * max(p.y - frame.height_fog.y, 0.0));
        }
        sum += w;
    }
    return light.color.rgb * ((th1 - th0) / h * sum / f32(LAMP_TAPS));
}

// The cluster (16 x 9 tiles by 32 slices) of the main camera's view a
// tile and a distance along its forward fall in, as its index.
fn cluster_index(tile: vec2<u32>, ahead: f32) -> u32 {
    let t = log(max(ahead, CLUSTER_NEAR) / CLUSTER_NEAR) / log(CLUSTER_FAR / CLUSTER_NEAR);
    let slice = min(u32(max(t, 0.0) * 32.0), 31u);
    return (slice * 9u + tile.y) * 16u + tile.x;
}

// How much of a lamp's light height fog scatters, by channel: nearly all
// of it, a little of its colour's hue. (Its colour itself is what it looks like lit by
// the sky, which a night darkens; lamps light it as brightly by night.)
fn height_fog_albedo() -> vec3<f32> {
    let c = frame.height_fog_color.rgb;
    return mix(c / max(max(c.r, max(c.g, c.b)), 1e-4), vec3(1.0), 0.5) * 0.9;
}

// The most lights of one cluster that light the height fog.
const FOG_LAMPS: u32 = 16u;

// The glow of the point and spot lights in the height fog along the main
// camera's ray from `eye` to `world`, from `start` units on: each light of
// the clusters the ray passes through counted once, in the slice its
// nearest point to the ray is in. Unshadowed and cheap: volumetric fog
// shadows them nearer the eye.
fn height_fog_lamps(world: vec3<f32>, eye: vec3<f32>, start: f32) -> vec3<f32> {
    let ray = world - eye;
    let d = length(ray);
    if d <= start || d < 1e-4 {
        return vec3(0.0);
    }
    let dir = ray / d;
    let clip = frame.cameras[0].view_projection * vec4(world, 1.0);
    if clip.w <= 1e-5 {
        return vec3(0.0);
    }
    let ndc = clip.xy / clip.w;
    let tile = clamp(
        vec2<u32>(vec2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5) * vec2(16.0, 9.0)),
        vec2(0u),
        vec2(15u, 8u),
    );
    let along = max(dot(dir, frame.cluster_axis.xyz), 1e-4);
    let first = cluster_index(tile, start * along) / 144u;
    let last = cluster_index(tile, d * along) / 144u;
    let g = frame.height_fog_color.w;
    var sum = vec3(0.0);
    for (var s = first; s <= last; s++) {
        let c = clusters[(s * 9u + tile.y) * 16u + tile.x];
        let count = min(c.y, FOG_LAMPS);
        for (var k = 0u; k < count; k++) {
            let light = lights[cluster_lights[c.x + k]];
            let tc = clamp(dot(light.position.xyz - eye, dir), start, d);
            if cluster_index(tile, tc * along) / 144u != s {
                continue;
            }
            // Dimmed by the fog between the eye and it.
            let clear = exp(-height_fog_depth(eye.y, dir.y, start, tc));
            sum += lamp_inscatter(light, eye, dir, start, d, g, 1.0, 0.5) * clear;
        }
    }
    return sum * height_fog_albedo();
}

// The face of a cube a direction points through (+x, -x, +y, -y, +z, -z),
// and where on it, with the same orientation the faces were drawn with.
struct CubeAt {
    face: i32,
    uv: vec2<f32>,
};

fn cube_at(d: vec3<f32>) -> CubeAt {
    let a = abs(d);
    var face = 0;
    var f = vec3(1.0, 0.0, 0.0);
    var u = vec3(0.0, -1.0, 0.0);
    if a.x >= a.y && a.x >= a.z {
        face = select(1, 0, d.x > 0.0);
        f = vec3(sign(d.x), 0.0, 0.0);
    } else if a.y >= a.z {
        face = select(3, 2, d.y > 0.0);
        f = vec3(0.0, sign(d.y), 0.0);
        u = vec3(0.0, 0.0, sign(d.y));
    } else {
        face = select(5, 4, d.z > 0.0);
        f = vec3(0.0, 0.0, sign(d.z));
    }
    let s = normalize(cross(f, u));
    let up = cross(s, f);
    let along = dot(d, f);
    let ndc = vec2(dot(d, s), dot(d, up)) / along;
    var out: CubeAt;
    out.face = face;
    out.uv = vec2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    return out;
}

// One probe's reflection along `r` from `world`, and how much it counts
// there: 0 outside its box, fading in to 1 over its blend distance.
fn probe_sample(probe: Probe, world: vec3<f32>, r: vec3<f32>, perceptual: f32) -> vec4<f32> {
    let local = world - probe.centre.xyz;
    let inside = probe.extents.xyz - abs(local);
    let margin = min(inside.x, min(inside.y, inside.z));
    if margin <= 0.0 || probe.params.w < 0.5 {
        return vec4(0.0);
    }
    let weight = clamp(margin / max(probe.params.x, 1e-4), 0.0, 1.0);
    var dir = r;
    if probe.extents.w > 0.5 {
        // Box projection: where the reflected ray leaves the box, seen
        // from the probe, so a room's walls reflect in the right place.
        let far = (sign(r) * probe.extents.xyz - local) / r;
        let t = min(far.x, min(far.y, far.z));
        dir = local + r * t;
    }
    let at = cube_at(normalize(dir));
    let layer = i32(probe.params.z) * 6 + at.face;
    let lod = perceptual * max(probe.params.y - 1.0, 0.0);
    let c = textureSampleLevel(probe_faces, probe_sampler, at.uv, layer, lod).rgb;
    return vec4(c * probe.centre.w, weight);
}

// The reflection along `r` from `world` through the probes whose boxes it's
// in, and how much they cover (0 in none: the environment shows). Like
// URP, the two that count most blend: the first by its weight, the second
// filling what's left.
fn probe_reflection(world: vec3<f32>, r: vec3<f32>, perceptual: f32) -> vec4<f32> {
    var first = vec4(0.0);
    var second = vec4(0.0);
    let count = min(frame.counts.y, 4u);
    for (var i = 0u; i < count; i++) {
        let s = probe_sample(frame.probes[i], world, r, perceptual);
        if s.a > first.a {
            second = first;
            first = s;
        } else if s.a > second.a {
            second = s;
        }
    }
    let rest = min(second.a, 1.0 - first.a);
    let cover = first.a + rest;
    if cover <= 0.0 {
        return vec4(0.0);
    }
    return vec4((first.rgb * first.a + second.rgb * rest) / cover, cover);
}

// How much of the sun reaches `world` (with normal `n`): 1 lit, 0 in full
// shadow. The cascade is picked by how far ahead of the camera it is, and
// blended into the next over the last tenth of its reach; past the last,
// shadows fade out.
fn sun_visibility(world: vec3<f32>, n: vec3<f32>) -> f32 {
    if frame.shadow.x < 0.5 {
        return 1.0;
    }
    let depth = dot(world - frame.shadow_eye.xyz, frame.shadow_ahead.xyz);
    let count = u32(frame.shadow.w);
    var cascade = 0u;
    loop {
        if cascade >= count || depth <= frame.shadow_splits[cascade] {
            break;
        }
        cascade++;
    }
    if cascade >= count {
        return 1.0;
    }
    var lit = cascade_visibility(cascade, world, n);
    if lit < 0.0 {
        lit = 1.0;
    }
    let end = frame.shadow_splits[cascade];
    let start = select(0.0, frame.shadow_splits[max(cascade, 1u) - 1u], cascade > 0u);
    let blend = smoothstep(end - (end - start) * 0.1, end, depth);
    if blend > 0.0 {
        var next = 1.0;
        if cascade + 1u < count {
            next = cascade_visibility(cascade + 1u, world, n);
            if next < 0.0 {
                next = 1.0;
            }
        }
        lit = mix(lit, next, blend);
    }
    return mix(1.0, lit, frame.shadow.y);
}

fn d_ggx(n_h: f32, a: f32) -> f32 {
    let a2 = a * a;
    let d = n_h * n_h * (a2 - 1.0) + 1.0;
    return a2 / (PI * d * d + 1e-7);
}

fn v_smith(n_v: f32, n_l: f32, a: f32) -> f32 {
    // Height-correlated Smith visibility, approximated (as URP does).
    let gv = n_l * (n_v * (1.0 - a) + a);
    let gl = n_v * (n_l * (1.0 - a) + a);
    return 0.5 / (gv + gl + 1e-5);
}

fn fresnel(f0: vec3<f32>, v_h: f32) -> vec3<f32> {
    return f0 + (1.0 - f0) * pow(1.0 - v_h, 5.0);
}

// What one light adds: Lambert diffuse and GGX specular, scaled so a light
// of intensity 1 shows a white surface at its own brightness.
fn shade(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, radiance: vec3<f32>,
         diffuse: vec3<f32>, f0: vec3<f32>, a: f32) -> vec3<f32> {
    let n_l = max(dot(n, l), 0.0);
    if n_l <= 0.0 {
        return vec3(0.0);
    }
    let h = normalize(v + l);
    let n_v = max(dot(n, v), 1e-4);
    let spec = d_ggx(max(dot(n, h), 0.0), a) * v_smith(n_v, n_l, a)
        * fresnel(f0, max(dot(v, h), 0.0));
    return (diffuse + spec * PI) * radiance * n_l;
}

// The environment gradient seen along `dir`.
fn environment(dir: vec3<f32>) -> vec3<f32> {
    if has_panorama() {
        return panorama_at(dir, 0.0);
    }
    let y = dir.y;
    if y >= 0.0 {
        return mix(frame.env_horizon.rgb, frame.env_sky.rgb, pow(y, 0.5));
    }
    return mix(frame.env_horizon.rgb, frame.env_ground.rgb, pow(-y, 0.5));
}

// What a surface facing `n` gets from the whole environment: the gradient
// blurred over the hemisphere it faces.
fn irradiance(n: vec3<f32>) -> vec3<f32> {
    if has_panorama() {
        // A few texels across the whole sphere: about the hemisphere's
        // average.
        return panorama_at(n, max(frame.env_panorama.x - 3.0, 0.0));
    }
    let y = n.y;
    let side = frame.env_horizon.rgb;
    let up = mix(side, frame.env_sky.rgb, 0.5);
    let down = mix(side, frame.env_ground.rgb, 0.5);
    return select(mix(side, down, -y), mix(side, up, y), y >= 0.0);
}

// The environment's specular, without an environment map: Karis's fit.
fn env_brdf(f0: vec3<f32>, roughness: f32, n_v: f32) -> vec3<f32> {
    let c0 = vec4(-1.0, -0.0275, -0.572, 0.022);
    let c1 = vec4(1.0, 0.0425, 1.04, -0.04);
    let r = roughness * c0 + c1;
    let a004 = min(r.x * r.x, exp2(-9.28 * n_v)) * r.x + r.y;
    let ab = vec2(-1.04, 1.04) * a004 + r.zw;
    return f0 * ab.x + ab.y;
}

// A cut-out's depth prepass: only whether the pixel is solid. Its shading
// then draws where the depth is equal, with no discard, so the GPU can
// still skip pixels hidden behind others (a discard stops that).
@fragment
fn fs_clip(in: VsOut) -> @location(0) vec4<f32> {
    let uv = in.uv * material.uv.xy + material.uv.zw;
    let alpha = textureSample(base_map, material_sampler, uv).a * material.base_color.a * in.color.a;
    if alpha < material.params.z {
        discard;
    }
    return vec4(0.0);
}

@fragment
fn fs_main(in: VsOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let uv = in.uv * material.uv.xy + material.uv.zw;
    let base = textureSample(base_map, material_sampler, uv) * material.base_color * in.color;
    let packed = textureSample(normal_map, material_sampler, uv);
    let surface = textureSample(metallic_map, material_sampler, uv);
    let occluded = textureSample(occlusion_map, material_sampler, uv).r;
    let glow = material.emission.rgb * textureSample(emission_map, material_sampler, uv).rgb;
    // CLIP BEGIN
    if material.params.z > 0.0 && base.a < material.params.z {
        discard;
    }
    // CLIP END
    if material.params.w > 0.5 {
        return vec4(fogged(base.rgb + glow, in.world, in.eye, in.probing), coverage(base.a));
    }

    var n = normalize(in.normal);
    if !front {
        n = -n;
    }
    if material.normal.y > 0.5 {
        // Tangent space: x along u, y up the texture (against v), z out.
        let t = normalize(in.tangent.xyz - n * dot(n, in.tangent.xyz));
        let b = cross(n, t) * in.tangent.w;
        var m = packed.xyz * 2.0 - 1.0;
        m = vec3(m.xy * material.normal.x, m.z);
        n = normalize(t * m.x + b * m.y + n * m.z);
    }

    let eye = in.eye;
    let v = normalize(eye - in.world);
    var metallic = material.params.x;
    var smoothness = material.params.y;
    if material.maps.x > 0.5 {
        if material.maps.y > 0.5 {
            // glTF: metallic in blue, roughness in green.
            metallic *= surface.b;
            smoothness = 1.0 - (1.0 - smoothness) * surface.g;
        } else {
            // URP: metallic in red, smoothness in alpha.
            metallic *= surface.r;
            smoothness *= surface.a;
        }
    }
    let perceptual = 1.0 - smoothness;
    let a = max(perceptual * perceptual, 0.002);
    let diffuse = base.rgb * (1.0 - metallic);
    let f0 = mix(vec3(0.04), base.rgb, metallic);

    var sun = frame.sun_color.rgb;
    if in.receives > 0.5 {
        sun *= sun_visibility(in.world, normalize(in.normal));
        if frame.cloud_color.w > 0.5 {
            sun *= cloud_shadow(in.world);
        }
    }
    var color = shade(n, v, frame.to_sun.xyz, sun, diffuse, f0, a);
    // Seen by the main camera: the lights of its cluster. Otherwise (a
    // probe's capture, another camera) the draw's own nearest eight.
    let clustered = frame.cluster.z > 0.5 && in.camera == 0u && in.probing < 0.5;
    var first = 0u;
    var count = 8u;
    if clustered {
        let tile = clamp(
            vec2<u32>(in.clip.xy / frame.cluster.xy * vec2(16.0, 9.0)),
            vec2(0u),
            vec2(15u, 8u),
        );
        let depth = max(dot(in.world - frame.cameras[0].eye.xyz, frame.cluster_axis.xyz), CLUSTER_NEAR);
        let t = log(depth / CLUSTER_NEAR) / log(CLUSTER_FAR / CLUSTER_NEAR);
        let slice = min(u32(t * 32.0), 31u);
        let c = clusters[(slice * 9u + tile.y) * 16u + tile.x];
        first = c.x;
        count = c.y;
    }
    for (var k = 0u; k < count; k++) {
        var index = 0u;
        if clustered {
            index = cluster_lights[first + k] + 1u;
        } else {
            index = (in.lights[k / 2u] >> (16u * (k % 2u))) & 0xFFFFu;
        }
        if index == 0u {
            break;
        }
        let light = lights[index - 1u];
        let to_light = light.position.xyz - in.world;
        let d2 = max(dot(to_light, to_light), 1e-4);
        let l = to_light * inverseSqrt(d2);
        // URP's falloff: inverse square, windowed to reach 0 at the range.
        let r2 = light.position.w * light.position.w;
        let window = clamp(1.0 - (d2 / r2) * (d2 / r2), 0.0, 1.0);
        var attenuation = window * window / d2;
        if light.direction.w > 0.5 {
            let c = dot(-l, light.direction.xyz);
            attenuation *= smoothstep(light.cone.x, light.cone.y, c);
        }
        if light.cone.z > 0.5 && attenuation > 0.0 && in.receives > 0.5 {
            attenuation *= spot_visibility(light, in.world, normalize(in.normal));
        }
        color += shade(n, v, l, light.color.rgb * attenuation, diffuse, f0, a);
    }
    let n_v = max(dot(n, v), 1e-4);
    let specular = env_brdf(f0, perceptual, n_v);
    let r = reflect(-v, n);
    var ambient = frame.ambient.rgb;
    var seen = frame.ambient.rgb;
    var strength = 1.0;
    if frame.env.x > 0.5 {
        // Rough surfaces see a blur of the environment; smooth ones a
        // sharp reflection of it.
        ambient = irradiance(n);
        seen = mix(environment(r), irradiance(r), perceptual);
        if has_panorama() {
            // Rougher surfaces see blurrier mip levels.
            // Each level is prefiltered for its roughness.
            seen = panorama_at(r, perceptual * max(frame.env_panorama.x - 1.0, 0.0));
        }
        strength = frame.env.y;
    }
    // Inside a reflection probe's box, it's what's reflected.
    if in.probing < 0.5 {
        let probe = probe_reflection(in.world, r, perceptual);
        seen = mix(seen, probe.rgb, probe.a);
        strength = mix(strength, 1.0, probe.a);
    }
    // Occlusion only darkens the light that comes from all round.
    let ao = mix(1.0, occluded, material.maps.z);
    color += (ambient * diffuse + seen * specular * strength) * ao;
    return vec4(fogged(color + glow, in.world, eye, in.probing), coverage(base.a));
}

// `color` seen through the distance fog and the height fog from `eye`.
// `probing` is 1 in a reflection probe's capture, which volumetric fog
// doesn't reach: there height fog starts at the eye.
fn fogged(color: vec3<f32>, world: vec3<f32>, eye: vec3<f32>, probing: f32) -> vec3<f32> {
    var c = color;
    let mode = frame.fog_color.w;
    if mode > 0.5 {
        let d = length(world - eye);
        var clear = 1.0;
        if mode < 1.5 {
            clear = clamp((frame.fog.y - d) / (frame.fog.y - frame.fog.x), 0.0, 1.0);
        } else if mode < 2.5 {
            clear = exp(-frame.fog.z * d);
        } else {
            let k = frame.fog.z * d;
            clear = exp(-k * k);
        }
        c = mix(frame.fog_color.rgb, c, clear);
    }
    if frame.height_fog.w > 0.5 {
        let ray = world - eye;
        let d = length(ray);
        let start = select(frame.height_fog_range.x, 0.0, probing > 0.5);
        c = height_fogged(c, eye, ray / max(d, 1e-6), start, d);
        // Lamps glow in it, seen by the main camera (whose clusters
        // list them).
        let main = frame.cluster.z > 0.5 && probing < 0.5
            && distance(eye, frame.cameras[0].eye.xyz) < 1e-3;
        if main {
            c += height_fog_lamps(world, eye, start);
        }
    }
    return c;
}

// Henyey-Greenstein's phase function, times 4 pi (so 1 everywhere when
// `g` is 0): how much of the light travelling at cosine `c` to the view
// a fog scatters towards the eye. `phase_hg` in volumetric.rs.
fn phase_hg4pi(c: f32, g: f32) -> f32 {
    let g2 = g * g;
    let d = max(1.0 + g2 - 2.0 * g * c, 1e-4);
    return (1.0 - g2) / (d * sqrt(d));
}

// How much height fog lies along the ray from `eye` along `dir`
// (normalised) between `t0` and `t1`: density times distance, integrated
// exactly. It's `density` at and below its height, thinning by `falloff`
// above. `height_fog_optical_depth` in volumetric.rs, which this must match.
fn height_fog_depth(eye_y: f32, dir_y: f32, t0: f32, t1: f32) -> f32 {
    let density = frame.height_fog.x;
    let base = frame.height_fog.y;
    let f = frame.height_fog.z;
    if t1 <= t0 {
        return 0.0;
    }
    // Split where the ray crosses the base height: flat below, thinning above.
    var below = 0.0;
    var a0 = t0;
    var a1 = t1;
    if abs(dir_y) < 1e-6 {
        if eye_y <= base {
            return density * (t1 - t0);
        }
    } else {
        let cross = (base - eye_y) / dir_y;
        if dir_y > 0.0 {
            // Rising: below the base until `cross`.
            let b = clamp(cross, t0, t1);
            below = b - t0;
            a0 = b;
        } else {
            // Falling: below the base after `cross`.
            let b = clamp(cross, t0, t1);
            below = t1 - b;
            a1 = b;
        }
    }
    var above = 0.0;
    if a1 > a0 {
        // density * exp(-f * (eye_y + dir_y * t - base)), integrated over t.
        let k = density * exp(-f * (eye_y + dir_y * a0 - base));
        let s = f * dir_y;
        let len = a1 - a0;
        if abs(s * len) < 1e-4 {
            above = k * len;
        } else {
            above = k * (1.0 - exp(-s * len)) / s;
        }
    }
    return density * below + above;
}

// What height fog looks like along `dir`: its colour, and the sun's light
// scattered forward through it.
fn height_fog_light(dir: vec3<f32>) -> vec3<f32> {
    let c = dot(dir, frame.to_sun.xyz);
    let sun = frame.sun_color.rgb * HEIGHT_FOG_SUN * phase_hg4pi(c, frame.height_fog_color.w);
    return frame.height_fog_color.rgb * (1.0 + sun);
}
const HEIGHT_FOG_SUN: f32 = 0.25;

// `color` `d` units along `dir` from `eye`, seen through the height fog from
// `start` units on.
fn height_fogged(color: vec3<f32>, eye: vec3<f32>, dir: vec3<f32>, start: f32, d: f32) -> vec3<f32> {
    let depth = height_fog_depth(eye.y, dir.y, start, d);
    if depth <= 0.0 {
        return color;
    }
    let clear = exp(-depth);
    return color * clear + height_fog_light(dir) * (1.0 - clear);
}

// An opaque surface covers its pixel whatever its colour's alpha, so it
// composites solidly when meshes are pixelated.
fn coverage(alpha: f32) -> f32 {
    return select(1.0, alpha, material.normal.z > 0.5);
}

// A reflection probe face's background: the environment, or the flat
// ambient without one.
@vertex
fn vs_capture_sky(@builtin(vertex_index) i: u32) -> SkyOut {
    return whole_view(i);
}

@fragment
fn fs_capture_sky(in: SkyOut) -> @location(0) vec4<f32> {
    if frame.env.x < 0.5 {
        return vec4(frame.ambient.rgb, 1.0);
    }
    let far = capture.inverse * vec4(in.ndc, 1.0, 1.0);
    let dir = normalize(far.xyz / far.w - capture.eye.xyz);
    var color = environment(dir);
    if frame.sky_sun.w > 0.5 {
        color += sun_glow(dir);
    }
    if frame.cloud_color.w > 0.5 {
        color = sky_clouds(dir, capture.eye.xyz, color);
    }
    if frame.height_fog.w > 0.5 {
        color = height_fogged(color, capture.eye.xyz, dir, 0.0, frame.height_fog_range.y);
    }
    return vec4(color, 1.0);
}

// Clouds: value noise summed over octaves (fBm), cut off by coverage. The
// sky and the ground's cloud shadows read the same layer.
fn cloud_hash(p: vec2<f32>) -> f32 {
    var q = fract(p * vec2(0.1031, 0.1030));
    q += dot(q, q.yx + 33.33);
    return fract((q.x + q.y) * q.x);
}

fn cloud_noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = cloud_hash(i);
    let b = cloud_hash(i + vec2(1.0, 0.0));
    let c = cloud_hash(i + vec2(0.0, 1.0));
    let d = cloud_hash(i + vec2(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

// Puffs: 1 at scattered points, falling to 0 a cell away (Worley noise).
fn cloud_cells(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    var m = 1.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let o = vec2(f32(x), f32(y));
            let h = vec2(cloud_hash(i + o), cloud_hash(i + o + 17.13));
            let r = o + h - f;
            m = min(m, dot(r, r));
        }
    }
    return 1.0 - sqrt(m);
}

// How much cloud there is over world `xz`, 0..1: broad fBm for where the
// clouds are, rounded puffs for their shape, and with `detail` (the sky,
// not shadows) smaller puffs and ragged edges.
fn cloud_density(xz: vec2<f32>, detail: bool) -> f32 {
    if volumetric_clouds() {
        return clamp(vc_flat(xz) * 1.5, 0.0, 1.0);
    }
    let t = frame.clouds_move.w;
    var p = (xz + frame.clouds_move.xy) * frame.clouds.w;
    // Each part drifts a little on its own, so shapes slowly change.
    let q = p * 0.45 + vec2(t * 0.004, 0.0);
    let base = cloud_noise(q) * 0.55 + cloud_noise(q * 2.1 + 3.7) * 0.3
        + cloud_noise(q * 4.3 - 1.9) * 0.15;
    var puff = cloud_cells(p * 1.2 + vec2(0.0, t * 0.006));
    var n = base * 0.62 + puff * 0.38;
    if detail {
        let small = cloud_cells(p * 3.1 + vec2(4.0, -t * 0.01));
        n += (small - 0.5) * 0.12 + (cloud_noise(p * 8.0 + t * 0.02) - 0.5) * 0.06;
    }
    let edge = mix(0.66, 0.32, frame.clouds.x);
    return smoothstep(edge, edge + 0.12, n);
}

// How much sunlight gets through the clouds to `world`: its shadow, along
// the light, on the cloud layer, without the fine detail.
fn cloud_shadow(world: vec3<f32>) -> f32 {
    let s = frame.to_sun.xyz;
    let up = cloud_layer() - world.y;
    if up <= 0.0 {
        return 1.0;
    }
    if volumetric_clouds() {
        // Through the layer's depth at the density where the light crosses it.
        let xz = world.xz + s.xz * (up / max(s.y, 0.12));
        let depth = vc_flat(xz) * vc_extinction() * frame.clouds_shape.x * 0.5;
        return 1.0 - frame.clouds_move.z * (1.0 - exp(-depth));
    }
    let xz = world.xz + s.xz * (up / max(s.y, 0.12));
    let d = cloud_density(xz, false) * frame.clouds.y;
    return 1.0 - frame.clouds_move.z * smoothstep(0.05, 0.6, d);
}

// The sky behind clouds seen along `dir` from `eye`, with them over it.
fn sky_clouds(dir: vec3<f32>, eye: vec3<f32>, behind: vec3<f32>) -> vec3<f32> {
    let up = cloud_layer() - eye.y;
    if dir.y <= 0.0 || up <= 0.0 {
        return behind;
    }
    // Where the view meets the layer; low rays are pulled in a little, as
    // if the layer curved down to the horizon.
    let t = up / (dir.y + 0.12);
    let xz = eye.xz + dir.xz * t;
    let d = cloud_density(xz, true);
    if d <= 0.0 {
        return behind;
    }
    let s = frame.to_sun.xyz;
    // How much cloud lies between here and the sun, a little way towards
    // it: what light reaches this part. Edges facing the sun are bright.
    let towards = normalize(s.xz + vec2(1e-4, 0.0)) * (0.25 / frame.clouds.w);
    let shade = cloud_density(xz + towards, false);
    let through = 0.35 + 0.65 * exp(-2.0 * max(shade - d * 0.4, 0.0) * frame.clouds.y);
    // Light scatters forward: a bright rim round the sun.
    let c = max(dot(dir, s), 0.0);
    let forward = 0.8 + 1.4 * pow(c, 10.0) * (1.0 - d * 0.6);
    // Sunlight from above, dimmer as the sun gets low.
    let sun = frame.sun_color.rgb * smoothstep(-0.1, 0.25, s.y);
    let sky = frame.env_sky.rgb * 0.7 + frame.env_horizon.rgb * 0.3;
    // Thick middles are darker underneath.
    let under = mix(1.2, 0.75, d * d);
    var color = sun * through * forward + sky * under;
    if frame.sky_sun.w > 0.5 {
        // With the sun low or just down, its glow lights them from below.
        let towards_sun = max(dot(dir, frame.sky_sun.xyz), 0.0);
        color += frame.sky_glow.rgb * (0.03 + 0.97 * pow(towards_sun, 4.0)) * 0.5;
    }
    color *= frame.cloud_color.rgb;
    // Far clouds fade into the haze at the horizon.
    let haze = 1.0 - exp(-t / (up * 10.0));
    color = mix(color, behind, haze * 0.8);
    let alpha = clamp(d * 1.2 * frame.clouds.y, 0.0, 1.0) * smoothstep(0.0, 0.12, dir.y);
    return mix(behind, color, alpha);
}

// Volumetric clouds (clouds.rs), shared by their march, the ground's
// shadows, and the flat clouds reflection probes and the ocean see. Each
// texture tiles every this many of a cloud's scale.
const VC_WEATHER_TILE: f32 = 12.0;
const VC_SHAPE_TILE: f32 = 3.0;
const VC_DETAIL_TILE: f32 = 0.25;
// How thick cloud of full density is: light is dimmed by e over this
// fraction of a cloud's scale.
const VC_EXTINCTION: f32 = 28.0;
// Where in the layer the flat clouds and shadows read it.
const VC_FLAT_HEIGHT: f32 = 0.2;

fn volumetric_clouds() -> bool {
    return frame.clouds_shape.z > 0.5;
}

// The height the flat clouds are seen at and cast shadows from.
fn cloud_layer() -> f32 {
    if volumetric_clouds() {
        return frame.clouds.z + frame.clouds_shape.x * VC_FLAT_HEIGHT;
    }
    return frame.clouds.z;
}

// Light is dimmed by e over 1 / this many units of full cloud.
fn vc_extinction() -> f32 {
    return frame.clouds.y * VC_EXTINCTION * frame.clouds.w;
}

// How much of the sky the weather map's `n` covers: `weather_coverage` in
// clouds.rs, which must match.
fn vc_coverage(n: f32) -> f32 {
    let low = 1.05 - clamp(frame.clouds.x, 0.0, 1.0) * 1.15;
    return smoothstep(low, low + 0.25, n);
}

// The weather over world `xz`: how much is covered, and the cloud type
// there (the layer's, varied a little from place to place).
fn vc_weather(xz: vec2<f32>) -> vec2<f32> {
    let uv = (xz + frame.clouds_move.xy) * (frame.clouds.w / VC_WEATHER_TILE);
    let w = textureSampleLevel(cloud_weather, cloud_sampler, uv, 0.0).rg;
    return vec2(vc_coverage(w.r), clamp(frame.clouds_shape.y + (w.g - 0.5) * 0.6, 0.0, 1.0));
}

// How cloud fills the layer at height `h` (0 its bottom, 1 its top) for
// type `t`: stratus (0) a low sheet, cumulus (1) heaps nearly to the top,
// rounded as they thin out upwards.
fn vc_profile(h: f32, t: f32) -> f32 {
    let top = mix(0.3, 1.0, t);
    let rise = smoothstep(0.0, mix(0.08, 0.14, t), h);
    let fall = 1.0 - smoothstep(top * mix(0.35, 0.45, t), top, h);
    return rise * fall;
}

// Where the shape noise is read for world `p`: drifting with the wind and
// slowly churning.
fn vc_shape_point(p: vec3<f32>) -> vec3<f32> {
    let t = frame.clouds_move.w;
    let q = vec3(p.x + frame.clouds_move.x, p.y * 1.5 - t * 0.6, p.z + frame.clouds_move.y);
    return q * (frame.clouds.w / VC_SHAPE_TILE);
}

// How much cloud there is at `p`, `h` up the layer, under weather `w`,
// 0..1, before the detail erodes it: the shape noise where the height
// profile holds it, eaten from below by what the weather leaves uncovered.
fn vc_shape(p: vec3<f32>, h: f32, w: vec2<f32>, lod: f32) -> f32 {
    if w.x <= 0.0 {
        return 0.0;
    }
    let profile = vc_profile(h, w.y);
    if profile <= 0.0 {
        return 0.0;
    }
    let base = textureSampleLevel(cloud_shape, cloud_sampler, vc_shape_point(p), lod).r;
    return clamp((base * profile - (1.0 - w.x)) / max(w.x, 1e-3), 0.0, 1.0);
}

// The layer as the flat clouds and the ground's shadows see it: its
// density low in the layer over `xz`, from a blurred level of the noise.
fn vc_flat(xz: vec2<f32>) -> f32 {
    let w = vc_weather(xz);
    let y = frame.clouds.z + frame.clouds_shape.x * VC_FLAT_HEIGHT;
    return vc_shape(vec3(xz.x, y, xz.y), VC_FLAT_HEIGHT, w, 2.0);
}

// The warm glow round the sun near the horizon.
fn sun_glow(dir: vec3<f32>) -> vec3<f32> {
    let c = max(dot(dir, frame.sky_sun.xyz), 0.0);
    let low = exp(-abs(dir.y) * 5.0);
    let near = pow(c, 12.0) * 0.7 + pow(c, 64.0) * 1.5;
    let band = pow(c, 3.0) * low * 0.45;
    return frame.sky_glow.rgb * (near + band) * smoothstep(-0.15, 0.02, dir.y);
}

fn star_hash(p: vec3<f32>) -> vec4<f32> {
    var q = fract(p * vec3(0.1031, 0.1030, 0.0973));
    q += dot(q, q.yzx + 33.33);
    let a = fract((q.xxy + q.yzz) * q.zyx);
    return vec4(a, fract((a.x + a.y) * a.z * 7.31));
}

// Stars: a few points in a grid of cells round the sky, twinkling.
fn stars(dir: vec3<f32>) -> f32 {
    let p = dir * 170.0;
    let cell = floor(p);
    let h = star_hash(cell);
    if h.w < 0.78 {
        return 0.0;
    }
    let star = cell + 0.2 + 0.6 * h.xyz;
    let d = length(p - star);
    let size = mix(0.18, 0.4, h.x * h.x);
    let twinkle = 0.75 + 0.25 * sin(frame.clouds_move.w * (1.5 + 3.0 * h.y) + h.z * 40.0);
    let bright = mix(0.3, 2.2, pow(h.y, 3.0));
    return smoothstep(size, 0.0, d) * bright * twinkle;
}

// The moon's disc, softly lit, with a faint halo.
fn moon(dir: vec3<f32>) -> vec3<f32> {
    let m = frame.sky_moon.xyz;
    let c = dot(dir, m);
    let radius = 0.0275; // about 1.6 degrees
    let edge = cos(radius);
    let disc = smoothstep(edge - 0.00004, edge + 0.00004, c);
    // A blotchy face.
    let side = normalize(cross(m, vec3(0.0, 1.0, 0.001)));
    let top = cross(side, m);
    let uv = vec2(dot(dir, side), dot(dir, top)) / radius;
    let mare = cloud_noise(uv * 1.7 + 11.0) * 0.7 + cloud_noise(uv * 3.9 - 4.0) * 0.3;
    let face = mix(1.0, 0.8, smoothstep(0.5, 0.75, mare));
    let halo = pow(max(c, 0.0), 400.0) * 0.12 + pow(max(c, 0.0), 40.0) * 0.03;
    return frame.sky_moon.w * (vec3(1.0, 0.98, 0.92) * 1.6 * disc * face
        + vec3(0.6, 0.7, 1.0) * halo);
}

struct SkyOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn vs_sky(@builtin(vertex_index) i: u32) -> SkyOut {
    return whole_view(i);
}

fn whole_view(i: u32) -> SkyOut {
    // One triangle over the whole view.
    let p = vec2(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0;
    var out: SkyOut;
    out.clip = vec4(p, 0.0, 1.0);
    out.ndc = p;
    return out;
}

@fragment
fn fs_sky(in: SkyOut) -> @location(0) vec4<f32> {
    let far = frame.sky_inverse * vec4(in.ndc, 1.0, 1.0);
    let dir = normalize(far.xyz / far.w - frame.sky_eye.xyz);
    var color = environment(dir);
    if frame.sky_sun.w > 0.5 {
        // A day-night sky: stars and the moon behind everything else, and
        // the glow round the sun.
        let above = smoothstep(-0.02, 0.06, dir.y);
        if frame.sky_glow.w > 0.0 {
            color += vec3(0.85, 0.9, 1.0) * stars(dir) * frame.sky_glow.w * above;
        }
        if frame.sky_moon.w > 0.0 {
            color += moon(dir) * above;
        }
        color += sun_glow(dir);
    }
    // The sun's disc, softened at its rim; a cosine above 1 means none.
    if frame.env.z <= 1.0 {
        var to_disc = frame.to_sun.xyz;
        var shown = 1.0;
        if frame.sky_sun.w > 0.5 {
            // Drawn where the sun is, only while the light is the sun's.
            to_disc = frame.sky_sun.xyz;
            shown = step(0.999, dot(to_disc, frame.to_sun.xyz))
                * smoothstep(-0.01, 0.01, dir.y);
        }
        let c = dot(dir, to_disc);
        let rim = 1.0 - frame.env.z;
        color += frame.sun_color.rgb * 4.0 * shown
            * smoothstep(frame.env.z - rim * 0.3, frame.env.z, c);
    }
    // Volumetric clouds are marched over the sky afterwards (clouds.rs).
    if frame.cloud_color.w > 0.5 && !volumetric_clouds() {
        color = sky_clouds(dir, frame.sky_eye.xyz, color);
    }
    if frame.height_fog.w > 0.5 {
        let eye = frame.sky_eye.xyz;
        color = height_fogged(color, eye, dir, frame.height_fog_range.x, frame.height_fog_range.y);
    }
    return vec4(color, 1.0);
}
"#;

pub const SHADOW_CASTER: &str = r#"
// Mesh depths as the sun sees them, for its shadow map.
// The map's view, and whether plants swaying about a pivot sway in it (x is
// 1: the nearest cascade) or stand still (so the rest stay cached).
struct CasterView {
    view_projection: mat4x4<f32>,
    options: vec4<f32>,
};
@group(0) @binding(0) var<uniform> caster: CasterView;
@group(0) @binding(1) var<storage, read> joints: array<mat4x4<f32>>;
// The same wind as the mesh shader, so swaying foliage's shadows sway too.
@group(0) @binding(2) var<uniform> wind: Wind;
@group(0) @binding(3) var<storage, read> sways: array<Sway>;

struct Instance {
    @location(5) model0: vec4<f32>,
    @location(6) model1: vec4<f32>,
    @location(7) model2: vec4<f32>,
    @location(8) model3: vec4<f32>,
    @location(9) normal0: vec4<f32>,
    @location(10) normal1: vec4<f32>,
    @location(15) skin: vec4<f32>,
};

@vertex
fn vs_main(
    @location(0) position: vec3<f32>,
    @location(4) color: vec4<f32>,
    @location(13) ids: vec4<u32>,
    @location(14) w: vec4<f32>,
    i: Instance,
) -> @builtin(position) vec4<f32> {
    return place_caster(position, color, ids, w, i);
}

// A cut-out's material (leaves, grass, fences): its alpha test, so its
// shadow has the holes it's drawn with. The first fields of the mesh
// shader's own.
struct Material {
    base_color: vec4<f32>,
    emission: vec4<f32>,
    params: vec4<f32>,  // metallic, smoothness, alpha clip, unlit
    uv: vec4<f32>,      // tiling, offset
};
@group(1) @binding(0) var<uniform> material: Material;
@group(1) @binding(1) var base_map: texture_2d<f32>;
@group(1) @binding(3) var material_sampler: sampler;

struct ClipOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) alpha: f32,
};

@vertex
fn vs_clip(
    @location(0) position: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(4) color: vec4<f32>,
    @location(13) ids: vec4<u32>,
    @location(14) w: vec4<f32>,
    @location(12) tint: vec4<f32>,
    i: Instance,
) -> ClipOut {
    var out: ClipOut;
    out.clip = place_caster(position, color, ids, w, i);
    out.uv = uv;
    out.alpha = color.a * tint.a;
    return out;
}

@fragment
fn fs_clip(in: ClipOut) {
    let uv = in.uv * material.uv.xy + material.uv.zw;
    let alpha = textureSample(base_map, material_sampler, uv).a * in.alpha * material.base_color.a;
    if alpha < material.params.z {
        discard;
    }
}

// Where a vertex lands in the map.
fn place_caster(position: vec3<f32>, color: vec4<f32>, ids: vec4<u32>, w: vec4<f32>, i: Instance) -> vec4<f32> {
    if i.normal1.w < 0.5 {
        // Doesn't cast: put it out of the map's depth range.
        return vec4(0.0, 0.0, -2.0, 1.0);
    }
    var p = position;
    if i.skin.x >= 0.0 {
        let start = u32(i.skin.x);
        let s = joints[start + ids.x] * w.x + joints[start + ids.y] * w.y
            + joints[start + ids.z] * w.z + joints[start + ids.w] * w.w;
        p = (s * vec4(p, 1.0)).xyz;
    }
    let model = mat4x4<f32>(i.model0, i.model1, i.model2, i.model3);
    var world = model * vec4(p, 1.0);
    if i.skin.y != 0.0 || i.skin.z > 0.0 {
        world = sway(p, world, model, i.skin, color, caster.options.x);
    }
    let clip = caster.view_projection * world;
    // Things behind the box still cast onto what's in it: clamp them to
    // its near face rather than clipping them away.
    return vec4(clip.xy, max(clip.z, 0.0), clip.w);
}
"#;

pub const MSAA_BLIT: &str = r#"
// The world drawn so far, copied texel for texel into every sample of the
// multisampled target meshes are drawn into.
@group(0) @binding(0) var world: texture_2d<f32>;

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let p = vec2(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0;
    return vec4(p, 0.0, 1.0);
}

@fragment
fn fs_main(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    return textureLoad(world, vec2<i32>(at.xy), 0);
}
"#;

pub const MIPMAP: &str = r#"
// One mip level from the one above: each texel the average of the four
// under it, by sampling their shared corner bilinearly.
@group(0) @binding(0) var above: texture_2d<f32>;
@group(0) @binding(1) var linear: sampler;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> VsOut {
    let p = vec2(f32((i << 1u) & 2u), f32(i & 2u));
    var out: VsOut;
    out.clip = vec4(p * 2.0 - 1.0, 0.0, 1.0);
    out.uv = vec2(p.x, 1.0 - p.y);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return textureSampleLevel(above, linear, in.uv, 0.0);
}
"#;

pub const PIXEL_COMPOSITE: &str = r#"
// Pixelated meshes, one texel per world pixel, over the world target: each
// texel covers a block of screen pixels.
@group(0) @binding(0) var meshes: texture_2d<f32>;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> VsOut {
    let p = vec2(f32((i << 1u) & 2u), f32(i & 2u));
    var out: VsOut;
    out.clip = vec4(p * 2.0 - 1.0, 0.0, 1.0);
    out.uv = vec2(p.x, 1.0 - p.y);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(meshes));
    let texel = min(vec2<i32>(in.uv * size), vec2<i32>(size) - 1);
    return textureLoad(meshes, texel, 0);
}
"#;

pub const PREFILTER_GGX: &str = r#"
// One mip level of a prefiltered environment: what a surface of the level's
// roughness reflects, by GGX importance sampling of the source (a cube of
// six array layers, or an equirectangular panorama), each sample read from a
// blurrier source mip the less likely it is ("filtered importance sampling"),
// so a few dozen samples are smooth.
const PI: f32 = 3.14159265;
const SAMPLES: u32 = 48u;

struct Params {
    // Roughness (GGX alpha), 1 for a cube source, the face drawn, unused.
    a: vec4<f32>,
    // The source's width and height, mip levels, first layer.
    source: vec4<f32>,
};
@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var cube_source: texture_2d_array<f32>;
@group(0) @binding(2) var flat_source: texture_2d<f32>;
@group(0) @binding(3) var linear: sampler;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> VsOut {
    let p = vec2(f32((i << 1u) & 2u), f32(i & 2u));
    var out: VsOut;
    out.clip = vec4(p * 2.0 - 1.0, 0.0, 1.0);
    out.uv = vec2(p.x, 1.0 - p.y);
    return out;
}

fn face_axes(face: i32) -> mat2x3<f32> {
    // The forward and up of each face, as the probe faces were drawn.
    var f = vec3(1.0, 0.0, 0.0);
    var u = vec3(0.0, -1.0, 0.0);
    switch face {
        case 1: { f = vec3(-1.0, 0.0, 0.0); }
        case 2: { f = vec3(0.0, 1.0, 0.0); u = vec3(0.0, 0.0, 1.0); }
        case 3: { f = vec3(0.0, -1.0, 0.0); u = vec3(0.0, 0.0, -1.0); }
        case 4: { f = vec3(0.0, 0.0, 1.0); }
        case 5: { f = vec3(0.0, 0.0, -1.0); }
        default: {}
    }
    return mat2x3<f32>(f, u);
}

// The direction through a face at uv, the inverse of the mesh shader's
// `cube_at`.
fn cube_dir(face: i32, uv: vec2<f32>) -> vec3<f32> {
    let axes = face_axes(face);
    let f = axes[0];
    let s = normalize(cross(f, axes[1]));
    let up = cross(s, f);
    let ndc = vec2(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    return normalize(f + s * ndc.x + up * ndc.y);
}

fn cube_face(d: vec3<f32>) -> i32 {
    let a = abs(d);
    if a.x >= a.y && a.x >= a.z {
        return select(1, 0, d.x > 0.0);
    } else if a.y >= a.z {
        return select(3, 2, d.y > 0.0);
    }
    return select(5, 4, d.z > 0.0);
}

fn read_cube(d: vec3<f32>, lod: f32) -> vec3<f32> {
    let face = cube_face(d);
    let axes = face_axes(face);
    let f = axes[0];
    let s = normalize(cross(f, axes[1]));
    let up = cross(s, f);
    let ndc = vec2(dot(d, s), dot(d, up)) / dot(d, f);
    let uv = vec2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    let layer = i32(params.source.w) + face;
    return textureSampleLevel(cube_source, linear, uv, layer, lod).rgb;
}

// Straight ahead (-z) in the middle, up at the top, as `panorama_at`.
fn flat_dir(uv: vec2<f32>) -> vec3<f32> {
    let around = (uv.x - 0.5) * 2.0 * PI;
    let polar = uv.y * PI;
    return vec3(sin(polar) * sin(around), cos(polar), -sin(polar) * cos(around));
}

fn read_flat(d: vec3<f32>, lod: f32) -> vec3<f32> {
    let u = atan2(d.x, -d.z) / (2.0 * PI) + 0.5;
    let v = acos(clamp(d.y, -1.0, 1.0)) / PI;
    return textureSampleLevel(flat_source, linear, vec2(u, v), lod).rgb;
}

fn hammersley(i: u32, n: u32) -> vec2<f32> {
    var bits = i;
    bits = (bits << 16u) | (bits >> 16u);
    bits = ((bits & 0x55555555u) << 1u) | ((bits & 0xAAAAAAAAu) >> 1u);
    bits = ((bits & 0x33333333u) << 2u) | ((bits & 0xCCCCCCCCu) >> 2u);
    bits = ((bits & 0x0F0F0F0Fu) << 4u) | ((bits & 0xF0F0F0F0u) >> 4u);
    bits = ((bits & 0x00FF00FFu) << 8u) | ((bits & 0xFF00FF00u) >> 8u);
    return vec2(f32(i) / f32(n), f32(bits) * 2.3283064365386963e-10);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let cube = params.a.y > 0.5;
    var n = flat_dir(in.uv);
    if cube {
        n = cube_dir(i32(params.a.z), in.uv);
    }
    let a = params.a.x;
    // The solid angle one source texel covers at the top level.
    var texel = 4.0 * PI / (params.source.x * params.source.y);
    if cube {
        texel = 4.0 * PI / (6.0 * params.source.x * params.source.y);
    }
    // Any vector not along n will do to build a frame round it.
    var other = vec3(0.0, 0.0, 1.0);
    if abs(n.z) > 0.999 {
        other = vec3(1.0, 0.0, 0.0);
    }
    let t = normalize(cross(other, n));
    let b = cross(n, t);
    var total = vec3(0.0);
    var weight = 0.0;
    for (var i = 0u; i < SAMPLES; i++) {
        let xi = hammersley(i, SAMPLES);
        // A half vector from GGX round n (n = v = r, as is usual).
        let phi = 2.0 * PI * xi.x;
        let cos_t = sqrt((1.0 - xi.y) / (1.0 + (a * a - 1.0) * xi.y));
        let sin_t = sqrt(1.0 - cos_t * cos_t);
        let h = normalize(t * (sin_t * cos(phi)) + b * (sin_t * sin(phi)) + n * cos_t);
        let l = normalize(2.0 * dot(n, h) * h - n);
        let n_l = dot(n, l);
        if n_l <= 0.0 {
            continue;
        }
        // Its probability, and the source mip whose texels are that big.
        let n_h = max(dot(n, h), 0.0);
        let a2 = a * a;
        let d = n_h * n_h * (a2 - 1.0) + 1.0;
        let pdf = a2 / (PI * d * d) * 0.25 + 1e-4;
        let solid = 1.0 / (f32(SAMPLES) * pdf);
        let lod = clamp(0.5 * log2(solid / texel) + 1.0, 0.0, params.source.z - 1.0);
        var c = vec3(0.0);
        if cube {
            c = read_cube(l, lod);
        } else {
            c = read_flat(l, lod);
        }
        total += c * n_l;
        weight += n_l;
    }
    return vec4(total / max(weight, 1e-4), 1.0);
}
"#;

/// Screen-space ambient occlusion from a run's depth buffer. `DEPTH_TYPE`,
/// `SAMPLES` and `KERNEL` are filled in by `ssao::occlude_source`.
pub const SSAO: &str = r#"
// How much of the open hemisphere above each mesh pixel is closed off by
// the meshes nearby, from the depth buffer alone. Writes the light left
// (1 open, 0 shut in) and the pixel's distance along the view (0 where no
// mesh is), for the depth-aware blur.
struct Occlusion {
    // Clip space back to the world, and the world to clip space.
    inverse: mat4x4<f32>,
    view_projection: mat4x4<f32>,
    eye: vec4<f32>,
    forward: vec4<f32>,
    // Radius in units, intensity, the distance it fades out by, unused.
    params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: Occlusion;
@group(0) @binding(1) var depth: DEPTH_TYPE;

const SAMPLES: u32 = SAMPLES_COUNTu;
var<private> KERNEL: array<vec3<f32>, SAMPLES_COUNT> = array<vec3<f32>, SAMPLES_COUNT>(KERNEL_VALUES);

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let p = vec2(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0;
    return vec4(p, 0.0, 1.0);
}

// The world position at a pixel, and 1 in w if a mesh is there (0 if not).
fn world_at(p: vec2<i32>) -> vec4<f32> {
    let size = vec2<i32>(textureDimensions(depth));
    let q = clamp(p, vec2(0), size - 1);
    let d = textureLoad(depth, q, 0);
    let uv = (vec2<f32>(q) + 0.5) / vec2<f32>(size);
    let at = u.inverse * vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, d, 1.0);
    return vec4(at.xyz / at.w, select(0.0, 1.0, d < 1.0));
}

// How far ahead of the camera a point is.
fn ahead(p: vec3<f32>) -> f32 {
    return dot(p - u.eye.xyz, u.forward.xyz);
}

// The way the camera looks at a point: from the eye for a perspective camera,
// straight ahead for an orthographic one (its clip w doesn't change).
fn view_ray(p: vec3<f32>) -> vec3<f32> {
    let m = u.view_projection;
    let perspective = any(vec3(m[0][3], m[1][3], m[2][3]) != vec3(0.0));
    return select(u.forward.xyz, p - u.eye.xyz, perspective);
}

@fragment
fn fs_occlude(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(at.xy);
    let centre = world_at(p);
    if centre.w == 0.0 {
        return vec4(1.0, 0.0, 0.0, 0.0);
    }
    let here = centre.xyz;
    let z = ahead(here);
    // The surface's normal from its neighbours, each way from the side that
    // lies closer, so edges don't bend it.
    let l = world_at(p - vec2(1, 0)).xyz;
    let r = world_at(p + vec2(1, 0)).xyz;
    let up = world_at(p - vec2(0, 1)).xyz;
    let dn = world_at(p + vec2(0, 1)).xyz;
    // At the frame's edge there's only one side: the other is this pixel.
    let last = vec2<i32>(textureDimensions(depth)) - 1;
    let dx = select(here - l, r - here, p.x == 0 || (p.x < last.x && abs(ahead(r) - z) < abs(z - ahead(l))));
    let dy = select(here - up, dn - here, p.y == 0 || (p.y < last.y && abs(ahead(dn) - z) < abs(z - ahead(up))));
    var n = cross(dx, dy);
    if dot(n, n) < 1e-20 {
        n = -u.forward.xyz;
    }
    n = normalize(n);
    // Turned to face the camera: against the ray to this point (a
    // perspective camera's rays fan out; against its forward, a floor seen
    // level would flip with the slightest noise and come out shut in).
    if dot(n, view_ray(here)) > 0.0 {
        n = -n;
    }
    // Two directions along the surface (Duff et al.), turned by a different
    // angle at each pixel (interleaved gradient noise) for the blur to even out.
    let s = select(-1.0, 1.0, n.z >= 0.0);
    let a = -1.0 / (s + n.z);
    let b = n.x * n.y * a;
    let t = vec3(1.0 + s * n.x * n.x * a, s * b, -s * n.x);
    let bt = vec3(b, s + n.y * n.y * a, -n.y);
    let turn = 6.2831853 * fract(52.9829189 * fract(dot(at.xy, vec2(0.06711056, 0.00583715))));
    let c = cos(turn);
    let sn = sin(turn);
    let radius = u.params.x;
    let size = vec2<f32>(textureDimensions(depth));
    // Past this a point counts as in front, which keeps flat ground open
    // with the depth buffer's own unevenness.
    let bias = 0.02 * radius + 0.001 * z;
    var occlusion = 0.0;
    for (var k = 0u; k < SAMPLES; k++) {
        let o = KERNEL[k];
        let turned = vec2(o.x * c - o.y * sn, o.x * sn + o.y * c);
        let point = here + (t * turned.x + bt * turned.y + n * o.z) * radius;
        let clip = u.view_projection * vec4(point, 1.0);
        if clip.w <= 0.0 {
            continue;
        }
        let ndc = clip.xy / clip.w;
        let uv = vec2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
        if any(uv < vec2(0.0)) || any(uv >= vec2(1.0)) {
            continue;
        }
        let seen = world_at(vec2<i32>(uv * size));
        if seen.w == 0.0 {
            continue;
        }
        let seen_z = ahead(seen.xyz);
        // Only what's near counts: a wall far in front doesn't shade.
        let near = smoothstep(0.0, 1.0, radius / max(abs(z - seen_z), 1e-4));
        occlusion += select(0.0, near, seen_z < ahead(point) - bias);
    }
    occlusion /= f32(SAMPLES);
    let fade = 1.0 - smoothstep(0.7 * u.params.z, u.params.z, z);
    let open = clamp(1.0 - occlusion * u.params.y * fade, 0.0, 1.0);
    return vec4(open, z, 0.0, 0.0);
}
"#;

pub const SSAO_BLUR: &str = r#"
// Evens out ambient occlusion's noise along one axis at a time, only
// mixing pixels at about the same distance so it doesn't bleed over edges;
// then multiplies it into the meshes.
@group(0) @binding(0) var source: texture_2d<f32>;

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let p = vec2(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0;
    return vec4(p, 0.0, 1.0);
}

fn blur(at: vec4<f32>, step: vec2<i32>) -> vec4<f32> {
    let p = vec2<i32>(at.xy);
    let size = vec2<i32>(textureDimensions(source));
    let centre = textureLoad(source, p, 0);
    if centre.y <= 0.0 {
        return centre;
    }
    let tolerance = 0.03 * centre.y + 0.02;
    var sum = 0.0;
    var total = 0.0;
    for (var i = -4; i <= 4; i++) {
        let s = textureLoad(source, clamp(p + step * i, vec2(0), size - 1), 0);
        if s.y <= 0.0 {
            continue;
        }
        let w = exp(-f32(i * i) / 8.0) * clamp(1.0 - abs(s.y - centre.y) / tolerance, 0.0, 1.0);
        sum += s.x * w;
        total += w;
    }
    return vec4(sum / max(total, 1e-4), centre.y, 0.0, 0.0);
}

@fragment
fn fs_blur_x(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    return blur(at, vec2(1, 0));
}

@fragment
fn fs_blur_y(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    return blur(at, vec2(0, 1));
}

// Multiplied over the run's colour: 1 (no change) wherever no mesh is.
@fragment
fn fs_apply(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let open = textureLoad(source, vec2<i32>(at.xy), 0).x;
    return vec4(open, open, open, 1.0);
}
"#;

/// Depth of field's blur (see `dof.rs`), after `FULLSCREEN`: the
/// prefilter, the gather over `KERNEL_VALUES`, the postfilter and the
/// combine over the world. Circles of confusion are radii in pixels,
/// negative in front of the focus.
pub const DOF: &str = r#"
struct Dof {
    // 0 Gaussian, 1 Bokeh; the widest blur in full-size pixels; full-size
    // pixels per world pixel; the widest blur in half-size texels.
    params: vec4<f32>,
    // Gaussian: start, end, near blurriest, near sharp.
    ranges: vec4<f32>,
    // Bokeh: focus, world pixels per unit; whether Gaussian blurs near.
    lens: vec4<f32>,
};

@group(0) @binding(0) var color: texture_2d<f32>;
@group(0) @binding(1) var depth: texture_2d<f32>;
@group(0) @binding(2) var lin: sampler;
@group(0) @binding(3) var<uniform> u: Dof;

const TAPS: u32 = TAPS_COUNTu;
var<private> KERNEL: array<vec2<f32>, TAPS_COUNT> = array<vec2<f32>, TAPS_COUNT>(KERNEL_VALUES);

// The circle of confusion at a distance, in full-size pixels: must match
// `DepthOfField::circle_of_confusion`.
fn coc(d: f32) -> f32 {
    let widest = u.params.y;
    var c: f32;
    if u.params.x < 0.5 {
        let far = clamp((d - u.ranges.x) / max(u.ranges.y - u.ranges.x, 1e-4), 0.0, 1.0);
        var near = 0.0;
        if u.lens.z > 0.5 {
            near = clamp((u.ranges.w - d) / max(u.ranges.w - u.ranges.z, 1e-4), 0.0, 1.0);
        }
        c = (far - near) * widest;
    } else {
        c = (d - u.lens.x) * u.lens.y / max(d, 1e-5) * u.params.z;
    }
    return clamp(c, -widest, widest);
}

fn max3(c: vec3<f32>) -> f32 {
    return max(c.r, max(c.g, c.b));
}

// Half size: the 2x2 world pixels under each texel, weighted by how blurred
// they are (so sharp pixels don't spread) and against fireflies, with the
// strongest circle either way, in half-size texels. In focus fades to black.
@fragment
fn fs_prefilter(in: VsOut) -> @location(0) vec4<f32> {
    let base = vec2<i32>(in.clip.xy) * 2;
    let size = vec2<i32>(textureDimensions(color));
    var sum = vec3(0.0);
    var total = 0.0;
    var lo = 0.0;
    var hi = 0.0;
    for (var i = 0; i < 4; i++) {
        let q = clamp(base + vec2(i & 1, i >> 1u), vec2(0), size - 1);
        let c = textureLoad(color, q, 0).rgb;
        let r = coc(textureLoad(depth, q, 0).r) * 0.5;
        let w = abs(r) / (max3(c) + 1.0);
        sum += c * w;
        total += w;
        lo = min(lo, r);
        hi = max(hi, r);
    }
    let r = select(lo, hi, hi >= -lo);
    let c = sum / max(total, 1e-4) * smoothstep(0.0, 1.0, abs(r));
    return vec4(c, r);
}

// Half size: the disc of taps. A tap counts for the background when both
// it and this texel are blurred out to it, and for the foreground when it
// is; the foreground's coverage is the alpha.
@fragment
fn fs_gather(in: VsOut) -> @location(0) vec4<f32> {
    let texel = 1.0 / vec2<f32>(textureDimensions(color));
    let centre = textureSampleLevel(color, lin, in.uv, 0.0);
    let radius = u.params.w;
    let margin = 2.0;
    var bg = vec4(0.0);
    var fg = vec4(0.0);
    for (var k = 0u; k < TAPS; k++) {
        let offset = KERNEL[k] * radius;
        let dist = length(offset);
        let s = textureSampleLevel(color, lin, in.uv + offset * texel, 0.0);
        let bg_coc = max(min(centre.a, s.a), 0.0);
        let bw = clamp((bg_coc - dist + margin) / margin, 0.0, 1.0);
        let fw = clamp((-s.a - dist + margin) / margin, 0.0, 1.0) * step(1.0, -s.a);
        bg += vec4(s.rgb, 1.0) * bw;
        fg += vec4(s.rgb, 1.0) * fw;
    }
    let b = bg.rgb / max(bg.a, 1e-4);
    let f = fg.rgb / max(fg.a, 1e-4);
    let alpha = clamp(fg.a * 3.14159265 / f32(TAPS), 0.0, 1.0);
    return vec4(mix(b, f, alpha), alpha);
}

// Half size: a small tent, smoothing between the taps.
@fragment
fn fs_postfilter(in: VsOut) -> @location(0) vec4<f32> {
    let t = 0.5 / vec2<f32>(textureDimensions(color));
    var c = textureSampleLevel(color, lin, in.uv - t, 0.0);
    c += textureSampleLevel(color, lin, in.uv + vec2(t.x, -t.y), 0.0);
    c += textureSampleLevel(color, lin, in.uv + vec2(-t.x, t.y), 0.0);
    c += textureSampleLevel(color, lin, in.uv + t, 0.0);
    return c * 0.25;
}

// Full size, blended over the world: by how far behind the focus this
// pixel is, and the foreground's coverage. Sharp pixels are left alone.
@fragment
fn fs_combine(in: VsOut) -> @location(0) vec4<f32> {
    let r = coc(textureLoad(depth, vec2<i32>(in.clip.xy), 0).r);
    let blurred = textureSampleLevel(color, lin, in.uv, 0.0);
    let far = smoothstep(2.0, 4.0, r);
    let alpha = far + blurred.a - far * blurred.a;
    if alpha <= 0.0 {
        discard;
    }
    return vec4(blurred.rgb, alpha);
}
"#;

/// Writes a run of meshes' distances along the view into depth of field's
/// depth, from the run's depth buffer (`DEPTH_TYPE`, of `SAMPLES`: the
/// nearest sample counts when multisampled, so an antialiased edge counts as
/// the mesh's; scaled up when pixelated). Pixels it didn't draw are kept.
pub const DOF_MESH_DEPTH: &str = r#"
struct Gather {
    // Clip space back to the world.
    inverse: mat4x4<f32>,
    eye: vec4<f32>,
    forward: vec4<f32>,
    // The depth of field target's size in pixels.
    size: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: Gather;
@group(0) @binding(1) var depth: DEPTH_TYPE;

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let p = vec2(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0;
    return vec4(p, 0.0, 1.0);
}

// The depth at a pixel: the nearest of its samples.
fn nearest(q: vec2<i32>) -> f32 {
    var d = 1.0;
    for (var i = 0; i < SAMPLES; i++) {
        d = min(d, textureLoad(depth, q, i));
    }
    return d;
}

@fragment
fn fs_main(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let size = vec2<i32>(textureDimensions(depth));
    let q = clamp(vec2<i32>(at.xy / u.size.xy * vec2<f32>(size)), vec2(0), size - 1);
    let d = nearest(q);
    if d >= 1.0 {
        discard;
    }
    let uv = (vec2<f32>(q) + 0.5) / vec2<f32>(size);
    let w = u.inverse * vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, d, 1.0);
    let ahead = dot(w.xyz / w.w - u.eye.xyz, u.forward.xyz);
    return vec4(max(ahead, 0.0), 0.0, 0.0, 0.0);
}
"#;

/// The sprite shader's vertex stage writing each sprite's depth (from a
/// second buffer; negative for none) where it covers, for depth of field.
pub const SPRITE_DEPTH: &str = r#"
const VIEW: vec2<f32> = vec2<f32>(640.0, 360.0);

@group(0) @binding(0) var sheet: texture_2d<f32>;
@group(0) @binding(1) var pixel_sampler: sampler;

struct Sprite {
    @location(0) pos: vec2<f32>,
    @location(1) size: vec2<f32>,
    @location(2) uv_min: vec2<f32>,
    @location(3) uv_max: vec2<f32>,
    @location(4) color: vec4<f32>,
    @location(5) crimson: vec2<f32>,
    // How far the top edge leans sideways, in pixels.
    @location(7) sway: f32,
    // Turned and scaled about `pivot`: the images of the x and y axes.
    @location(8) turn: vec4<f32>,
    @location(9) pivot: vec2<f32>,
};

// A corner of a sprite, turned about its pivot. An unturned sprite keeps
// its corners exactly, so pixel art stays on the pixel grid.
fn turned(p: vec2<f32>, turn: vec4<f32>, pivot: vec2<f32>) -> vec2<f32> {
    if all(turn == vec4(1.0, 0.0, 0.0, 1.0)) {
        return p;
    }
    return pivot + mat2x2<f32>(turn.xy, turn.zw) * (p - pivot);
}

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) alpha: f32,
    @location(2) @interpolate(flat) depth: f32,
};

@vertex
fn vs_main(@builtin(vertex_index) i: u32, s: Sprite, @location(6) depth: f32) -> VsOut {
    var corners = array<vec2<f32>, 6>(
        vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(0.0, 1.0),
        vec2(0.0, 1.0), vec2(1.0, 0.0), vec2(1.0, 1.0),
    );
    let c = corners[i];
    let ndc = turned(s.pos + c * s.size + vec2(s.sway * (1.0 - c.y), 0.0), s.turn, s.pivot) / VIEW * 2.0 - 1.0;
    var out: VsOut;
    // A sprite with no depth folds to a point off screen: nothing drawn.
    out.clip = select(vec4(ndc.x, -ndc.y, 0.0, 1.0), vec4(2.0, 2.0, 0.0, 1.0), depth < 0.0);
    out.uv = mix(s.uv_min, s.uv_max, c);
    out.alpha = s.color.a;
    out.depth = depth;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let coverage = textureSampleLevel(sheet, pixel_sampler, in.uv, 0.0).a * in.alpha;
    if coverage < 0.5 {
        discard;
    }
    return vec4(in.depth, 0.0, 0.0, 0.0);
}
"#;

/// The rectangle shader's vertex stage writing each rectangle's depth
/// (from a second buffer; negative for none) where it is at least half
/// opaque, for depth of field.
pub const RECT_DEPTH: &str = r#"
const VIEW: vec2<f32> = vec2<f32>(640.0, 360.0);

struct Rect {
    @location(0) pos: vec2<f32>,
    @location(1) edge_x: vec2<f32>,
    @location(2) edge_y: vec2<f32>,
    @location(3) color: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) alpha: f32,
    @location(1) @interpolate(flat) depth: f32,
};

@vertex
fn vs_main(@builtin(vertex_index) i: u32, rect: Rect, @location(4) depth: f32) -> VsOut {
    var corners = array<vec2<f32>, 6>(
        vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(0.0, 1.0),
        vec2(0.0, 1.0), vec2(1.0, 0.0), vec2(1.0, 1.0),
    );
    let c = corners[i];
    let ndc = (rect.pos + c.x * rect.edge_x + c.y * rect.edge_y) / VIEW * 2.0 - 1.0;
    var out: VsOut;
    // A rectangle with no depth (or too faint to count) folds off screen.
    let skip = depth < 0.0 || rect.color.a < 0.5;
    out.clip = select(vec4(ndc.x, -ndc.y, 0.0, 1.0), vec4(2.0, 2.0, 0.0, 1.0), skip);
    out.alpha = rect.color.a;
    out.depth = depth;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return vec4(in.depth, 0.0, 0.0, 0.0);
}
"#;

/// Wind and foliage bending, added to the end of both [`MESH`] and
/// [`SHADOW_CASTER`] (which each bind `wind`). Keep `wind_at` in step with
/// `Wind::at` in `mesh.rs`, which particles and tests use.
pub const WIND: &str = r#"
// One wind zone: Directional blows one way everywhere, Spherical blows out
// from its centre and fades to nothing at its radius.
struct WindZone {
    place: vec4<f32>,  // centre xyz, radius
    way: vec4<f32>,    // direction xyz (normalised), 1 if spherical
    force: vec4<f32>,  // main, turbulence, pulse magnitude, pulse frequency
};

struct Wind {
    // Zones, benders, seconds, 1 when the scene has wind zones (else the
    // gentle sway of a scene without any).
    counts: vec4<f32>,
    zones: array<WindZone, 8>,
    // What pushes foliage aside: xyz, radius; strength in `strengths`,
    // four to a vec4.
    benders: array<vec4<f32>, 64>,
    strengths: array<vec4<f32>, 16>,
};

const WIND_TAU: f32 = 6.28318531;

// How fast gusts roll along a zone's wind, in units a second.
fn gust_speed(main: f32) -> f32 {
    return 3.0 + 2.0 * abs(main);
}

// The gust on top of the main wind at `along` units down the wind: a wave
// of `frequency` gusts a second rolling with it, uneven from one to the
// next. 0 to `magnitude`.
fn gust(along: f32, t: f32, main: f32, magnitude: f32, frequency: f32) -> f32 {
    if frequency <= 0.0 || magnitude == 0.0 {
        return 0.0;
    }
    let speed = gust_speed(main);
    let p = (along - t * speed) * frequency / speed;
    let s = 0.5 + 0.5 * sin(p * WIND_TAU);
    let uneven = 0.5 + 0.5 * sin(p * WIND_TAU * 0.37 + 1.7);
    return magnitude * s * s * s * (0.55 + 0.45 * uneven);
}

// Unsteady swirls, about -1 to 1 on x and z.
fn turbulence(p: vec3<f32>, t: f32) -> vec3<f32> {
    let x = sin(t * 2.7 + p.x * 0.9 + p.z * 0.4) + 0.5 * sin(t * 5.3 + p.z * 1.7);
    let z = cos(t * 2.3 + p.z * 0.8 - p.x * 0.5) + 0.5 * sin(t * 4.1 + p.x * 1.3);
    return vec3(x, 0.0, z) / 1.5;
}

// The wind at `p`: its way times its strength, from every zone.
fn wind_at(p: vec3<f32>) -> vec3<f32> {
    let t = wind.counts.z;
    var sum = vec3(0.0);
    let count = min(u32(wind.counts.x), 8u);
    for (var n = 0u; n < count; n++) {
        let z = wind.zones[n];
        var way = z.way.xyz;
        var along = dot(p, way);
        var fade = 1.0;
        if z.way.w > 0.5 {
            let out = p - z.place.xyz;
            let d = length(out);
            fade = clamp(1.0 - d / max(z.place.w, 1e-4), 0.0, 1.0);
            way = select(vec3(0.0), out / d, d > 1e-4);
            along = d;
        }
        let g = gust(along, t, z.force.x, z.force.z, z.force.w);
        sum += (way * z.force.x * (1.0 + g) + turbulence(p, t) * z.force.y) * fade;
    }
    return sum;
}

// One plant swaying about its pivot (`MeshFlags::sway`).
struct Sway {
    pivot: vec4<f32>,   // xyz in the world, height
    motion: vec4<f32>,  // bend, flutter, stiffness, mask code + phase
};

// `world` tilted away from the frame's benders about `root`: almost flat
// within half a bender's radius, standing again at its edge.
fn part(world_in: vec4<f32>, root: vec3<f32>) -> vec4<f32> {
    var world = world_in;
    var tilt = vec2(0.0);
    let count = min(u32(wind.counts.y), 64u);
    for (var n = 0u; n < count; n++) {
        let b = wind.benders[n];
        let s = wind.strengths[n / 4u][n % 4u];
        let off = root.xz - b.xz;
        let d = length(off);
        let above = b.y - root.y;
        if d < b.w && above > -0.5 * b.w && above < 1.5 * b.w + 0.5 {
            let g = clamp(2.0 - 2.0 * d / b.w, 0.0, 1.0);
            let away = select(vec2(1.0, 0.0), off / d, d > 1e-4);
            tilt += away * s * g * (2.0 - g);
        }
    }
    let amount = length(tilt);
    if amount > 1e-4 {
        let angle = min(amount, 1.0) * 1.35;
        let rel = world.xyz - root;
        let up = rel.y;
        let way = tilt / amount;
        world = vec4(
            world.x + way.x * up * sin(angle),
            root.y + up * cos(angle),
            world.z + way.y * up * sin(angle),
            world.w,
        );
    }
    return world;
}

// A plant's vertex at `world_in` swayed about its pivot, as Unity's tree
// wind and Unreal's foliage materials do it: the trunk leans along the wind
// (gusts and all) and rocks about that lean, more the higher up, slower and
// less the stiffer it is; leaves and branch tips flutter quickly on top,
// more the farther they are from the trunk (or as a vertex colour paints
// them). The pivot sets each plant's rhythm, so neighbours differ.
fn sway_plant(
    world_in: vec4<f32>,
    model: mat4x4<f32>,
    color: vec4<f32>,
    s: Sway,
    interactive: bool,
) -> vec4<f32> {
    var world = world_in;
    let pivot = s.pivot.xyz;
    let tall = max(s.pivot.w, 1e-3);
    if interactive {
        world = part(world, pivot);
    }
    let up = normalize(model[1].xyz);
    let rel = world_in.xyz - pivot;
    let above = dot(rel, up);
    if above <= 0.0 {
        return world;
    }
    let h = min(above / tall, 1.5);
    let code = floor(s.motion.w);
    let t = wind.counts.z;
    let spot = fract(sin(dot(pivot.xz, vec2(12.9898, 78.233))) * 43758.5453);
    let phase = (fract(s.motion.w) + spot) * WIND_TAU;
    // The wind at the pivot, across the plant; a breeze without zones.
    var w = select(vec3(0.6, 0.0, 0.25), wind_at(pivot), wind.counts.w > 0.5);
    w -= up * dot(w, up);
    let strength = min(length(w), 4.0);
    if strength < 1e-4 {
        return world;
    }
    let way = w / length(w);
    let side = cross(up, way);
    let stiff = s.motion.z;
    // The trunk: a lean along the wind, rocking slowly about it.
    let rate = mix(1.6, 0.55, stiff);
    let rock = 0.6 * sin(t * rate + phase) + 0.25 * sin(t * rate * 2.13 + phase * 1.7);
    let sideways = 0.3 * sin(t * rate * 0.77 + phase * 2.3);
    let lean = strength * s.motion.x * (1.0 - 0.75 * stiff) * 0.07;
    let tilt = way * lean * (0.7 + 0.45 * rock) + side * lean * sideways;
    // Rigid: one lean for the whole model; else bending up the trunk.
    let bend = select(h * h, h, code > 4.5);
    var offset = tilt * tall * bend;
    // The tip drops as it leans, so it keeps about its length.
    let l = length(offset);
    offset -= up * min(l * l / (2.0 * above), l);
    // Leaves and twigs: a quick shiver, each corner a little out of step.
    if code < 4.5 && s.motion.y > 0.0 {
        let radial = length(rel - up * above);
        var leaf = clamp(radial / (0.35 * tall), 0.0, 1.0) * min(h * 1.5, 1.0);
        if code > 0.5 {
            leaf = color[min(u32(code) - 1u, 3u)];
        }
        let quick = t * (7.0 + 4.0 * strength) * mix(1.0, 0.7, stiff);
        let own = dot(world_in.xyz, vec3(1.9, 2.7, 1.3)) + phase;
        let shiver = 0.6 * sin(quick + own) + 0.4 * sin(quick * 1.73 + own * 1.31);
        let amount = s.motion.y * leaf * (0.15 + 0.35 * strength) * 0.02 * tall;
        offset += (up * 0.5 + way * 0.6 + side * (0.4 * sin(own))) * shiver * amount;
    }
    return vec4(world.xyz + offset, world.w);
}

// A vertex (`local`, placed at `world` by `model`, coloured `color`) moved
// by the wind. A negative `skin.y` is a plant swaying about a pivot (entry
// -1 - skin.y of `sways`), drawn still unless `full` is 1 (far shadow
// cascades). Otherwise it's foliage: parted round the benders near its
// root if `skin.z` is 1, then swayed as far as `skin.y` (its flexibility,
// 0 to 1) lets it.
fn sway(
    local: vec3<f32>,
    world_in: vec4<f32>,
    model: mat4x4<f32>,
    skin: vec4<f32>,
    color: vec4<f32>,
    full: f32,
) -> vec4<f32> {
    if skin.y < 0.0 {
        if full < 0.5 {
            return world_in;
        }
        let s = sways[u32(-skin.y) - 1u];
        return sway_plant(world_in, model, color, s, skin.z > 0.5);
    }
    var world = world_in;
    let root = model[3].xyz;
    let height = max(local.y, 0.0);
    let tall = height * length(model[1].xyz);
    let t = wind.counts.z;
    if skin.z > 0.5 && tall > 0.0 {
        world = part(world, root);
    }
    if skin.y <= 0.0 {
        return world;
    }
    if wind.counts.w < 0.5 {
        // No wind zones: a gentle sway, each place a little out of step
        // with the next.
        let phase = world.x * 0.37 + world.z * 0.23;
        let bend = skin.y * height * height * 0.12;
        return vec4(
            world.x + bend * sin(t * 1.9 + phase),
            world.y,
            world.z + bend * 0.6 * cos(t * 1.4 + phase * 1.3),
            world.w,
        );
    }
    // Leans along the wind at the root, fluttering about that lean; the
    // tip drops as it leans, so it keeps about its length.
    let w = wind_at(root).xz;
    let strength = length(w);
    let phase = world.x * 0.61 + world.z * 0.43;
    let flutter = 1.0 + 0.3 * sin(t * (3.0 + 2.0 * strength) + phase);
    var lean = w * flutter * skin.y * height * height * length(model[1].xyz) * 0.6;
    let reach = length(lean);
    let most = tall * 0.85;
    if reach > most {
        lean *= most / reach;
    }
    let l = min(reach, most);
    let drop = select(0.0, l * l / (2.0 * tall), tall > 0.0);
    return vec4(world.x + lean.x, world.y - drop, world.z + lean.y, world.w);
}
"#;

/// Volumetric fog's march, added after [`MESH`] and [`WIND`] (whose frame,
/// shadows, lights, environment and wind it reads as group 0): see
/// volumetric.rs. Its own bindings are group 1 from 20 on, clear of the
/// mesh material's.
pub const VOLUMETRIC: &str = r#"
// One fog volume: a box in its own space.
struct VfVolume {
    to_local: mat4x4<f32>,
    half: vec4<f32>,   // half size, edge fade
    color: vec4<f32>,  // linear albedo, density
    noise: vec4<f32>,  // 1 / scale, strength, 1 if reactive
    drift: vec4<f32>,  // how fast its noise moves
};

struct Volumetric {
    inverse: mat4x4<f32>,
    eye: vec4<f32>,      // xyz, seconds
    forward: vec4<f32>,  // xyz, how far it's marched
    params: vec4<f32>,   // anisotropy, steps, volumes, 1 if height fog is marched
    size: vec4<f32>,     // marched width, height; the world target's
    wind: vec4<f32>,     // the steady wind
    volumes: array<VfVolume, 16>,
};
@group(1) @binding(20) var<uniform> vf: Volumetric;
@group(1) @binding(21) var vf_depth: texture_2d<f32>;

const VF_MAX_VOLUMES: u32 = 8u;
const VF_MAX_STIRS: u32 = 8u;
// The most point and spot lights that light one step of the march.
const VF_LIGHTS: u32 = 16u;
const VF_STIR_REACH: f32 = 1.6;
// Fog parts further round a body than grass does: this many of its
// bender's radii.
const VF_STIR_RADIUS: f32 = 1.5;
// It reaches 1 / this further up than across.
const VF_STIR_UP: f32 = 0.4;

struct VfOut {
    @location(0) scatter: vec4<f32>,
    @location(1) depth: vec4<f32>,
};

@vertex
fn vs_volumetric(@builtin(vertex_index) i: u32) -> SkyOut {
    return whole_view(i);
}

// Interleaved gradient noise: a different offset for each pixel, evenly
// spread over its neighbours.
fn vf_ign(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2(0.06711056, 0.00583715))));
}

fn vf_hash(p: vec3<f32>) -> f32 {
    var q = fract(p * vec3(0.1031, 0.1030, 0.0973));
    q += dot(q, q.yzx + 33.33);
    return fract((q.x + q.y) * q.z);
}

// Smooth value noise, 0..1.
fn vf_noise(p: vec3<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = mix(vf_hash(i), vf_hash(i + vec3(1.0, 0.0, 0.0)), u.x);
    let b = mix(vf_hash(i + vec3(0.0, 1.0, 0.0)), vf_hash(i + vec3(1.0, 1.0, 0.0)), u.x);
    let c = mix(vf_hash(i + vec3(0.0, 0.0, 1.0)), vf_hash(i + vec3(1.0, 0.0, 1.0)), u.x);
    let d = mix(vf_hash(i + vec3(0.0, 1.0, 1.0)), vf_hash(i + vec3(1.0, 1.0, 1.0)), u.x);
    return mix(mix(a, b, u.y), mix(c, d, u.y), u.z);
}

// Billowing wisps: two octaves, the second turned against the first.
fn vf_fbm(p: vec3<f32>) -> f32 {
    let q = vec3(p.x * 0.8 + p.z * 0.6, p.y, p.z * 0.8 - p.x * 0.6) * 2.03 + vec3(5.2, 1.3, 2.8);
    return vf_noise(p) * 0.65 + vf_noise(q) * 0.35;
}

// How much of the sun reaches `p` in the fog: one filtered tap of its
// cascade, softened by the shadow strength. Cheaper than surfaces'
// `sun_visibility`: the steps' jitter and the blur smooth it.
fn vf_sun(p: vec3<f32>) -> f32 {
    if frame.shadow.x < 0.5 {
        return 1.0;
    }
    let depth = dot(p - frame.shadow_eye.xyz, frame.shadow_ahead.xyz);
    let count = u32(frame.shadow.w);
    var cascade = 0u;
    loop {
        if cascade >= count || depth <= frame.shadow_splits[cascade] {
            break;
        }
        cascade++;
    }
    if cascade >= count {
        return 1.0;
    }
    let q = p + frame.to_sun.xyz * frame.shadow_bias.y * frame.shadow_texels[cascade];
    let clip = frame.shadow_view_projection[cascade] * vec4(q, 1.0);
    let ndc = clip.xyz / clip.w;
    let uv = vec2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    if any(uv < vec2(0.0)) || any(uv > vec2(1.0)) || ndc.z > 1.0 || ndc.z < 0.0 {
        return 1.0;
    }
    let lit = textureSampleCompareLevel(shadow_map, shadow_sampler, uv, i32(cascade), ndc.z);
    return mix(1.0, lit, frame.shadow.y);
}

// The light from all round that fog volumes are lit by: the environment
// above and below, averaged, or the sun's flat ambient without one.
fn vf_ambient() -> vec3<f32> {
    if frame.env.x > 0.5 {
        return (irradiance(vec3(0.0, 1.0, 0.0)) + irradiance(vec3(0.0, -1.0, 0.0))) * 0.5;
    }
    return frame.ambient.rgb;
}

// Height fog's density at height `y`.
fn vf_height_density(y: f32) -> f32 {
    return frame.height_fog.x * exp(-frame.height_fog.z * max(y - frame.height_fog.y, 0.0));
}

// What the point and spot lights of `p`'s cluster scatter towards the eye
// looking along `dir`: the first [`VF_LIGHTS`] that reach it, each seen
// through one tap of its shadow maps if it casts shadows, so a lamp's cone
// shows the shadows of what's in it. Each light's tap is moved along the
// step by its own share of it (`jitter` and the golden ratio), so lights'
// steps and shadow edges don't band together; the blur smooths it.
fn vf_lights(p: vec3<f32>, dir: vec3<f32>, tile: vec2<u32>, g: f32, jitter: f32, dt: f32) -> vec3<f32> {
    if frame.cluster.z < 0.5 {
        return vec3(0.0);
    }
    let ahead = dot(p - frame.cameras[0].eye.xyz, frame.cluster_axis.xyz);
    let c = clusters[cluster_index(tile, ahead)];
    var sum = vec3(0.0);
    var used = 0u;
    for (var k = 0u; k < c.y; k++) {
        if used >= VF_LIGHTS {
            break;
        }
        let light = lights[cluster_lights[c.x + k]];
        let shift = fract(jitter + f32(k) * 0.618034) - 0.5;
        let q = p + dir * (dt * shift);
        let to_light = light.position.xyz - q;
        let attenuation = lamp_falloff(light, to_light, 0.25);
        if attenuation <= 0.0 {
            continue;
        }
        used++;
        var lit = attenuation;
        if light.cone.z > 0.5 {
            lit *= light_shadow_tap(light, q);
        }
        let l = normalize(to_light);
        sum += light.color.rgb * lit * phase_hg4pi(dot(dir, l), g);
    }
    return sum;
}

@fragment
fn fs_volumetric(in: SkyOut) -> VfOut {
    var out: VfOut;
    out.scatter = vec4(0.0, 0.0, 0.0, 1.0);
    // The world pixel at the middle of this marched one, and its depth.
    let full = vf.size.zw;
    let uv = in.clip.xy / vf.size.xy;
    let fp = clamp(vec2<i32>(uv * full), vec2(0), vec2<i32>(full) - 1);
    let ahead = textureLoad(vf_depth, fp, 0).r;
    out.depth = vec4(ahead, 0.0, 0.0, 0.0);
    let fuv = (vec2<f32>(fp) + 0.5) / full;
    let ndc = vec2(fuv.x * 2.0 - 1.0, 1.0 - fuv.y * 2.0);
    let n4 = vf.inverse * vec4(ndc, 0.0, 1.0);
    let f4 = vf.inverse * vec4(ndc, 1.0, 1.0);
    let origin = n4.xyz / n4.w;
    let dir = normalize(f4.xyz / f4.w - origin);
    let forward = vf.forward.xyz;
    let eye = vf.eye.xyz;
    // From the near plane to the surface (or as far as it's marched).
    let dist = min(
        (ahead - dot(origin - eye, forward)) / max(dot(dir, forward), 1e-4),
        vf.forward.w,
    );
    if dist <= 0.0 {
        return out;
    }

    // The volumes this ray passes through, and where.
    let march_height = vf.params.w > 0.5 && frame.height_fog.w > 0.5;
    var t0 = dist;
    var t1 = 0.0;
    if march_height {
        t0 = 0.0;
        t1 = dist;
    }
    var ids: array<u32, 8>;
    var spans: array<vec2<f32>, 8>;
    var count = 0u;
    var reactive = false;
    let total = min(u32(vf.params.z), 16u);
    for (var i = 0u; i < total; i++) {
        if count >= VF_MAX_VOLUMES {
            break;
        }
        let v = vf.volumes[i];
        let o = (v.to_local * vec4(origin, 1.0)).xyz;
        var d = (v.to_local * vec4(dir, 0.0)).xyz;
        d = select(d, vec3(1e-7), abs(d) < vec3(1e-7));
        let a = (-v.half.xyz - o) / d;
        let b = (v.half.xyz - o) / d;
        let lo = max(max(min(a.x, b.x), min(a.y, b.y)), min(a.z, b.z));
        let hi = min(min(max(a.x, b.x), max(a.y, b.y)), max(a.z, b.z));
        let s = max(lo, 0.0);
        let e = min(hi, dist);
        if e > s {
            ids[count] = i;
            spans[count] = vec2(s, e);
            count++;
            t0 = min(t0, s);
            t1 = max(t1, e);
            reactive = reactive || v.noise.z > 0.5;
        }
    }
    if t1 <= t0 {
        return out;
    }

    // The benders near this ray, for reactive volumes.
    var stirs: array<vec4<f32>, 8>;
    var stir_strength: array<f32, 8>;
    var stir_count = 0u;
    if reactive {
        let benders = min(u32(wind.counts.y), 64u);
        for (var n = 0u; n < benders; n++) {
            if stir_count >= VF_MAX_STIRS {
                break;
            }
            let b = wind.benders[n];
            let s = wind.strengths[n / 4u][n % 4u];
            let along = clamp(dot(b.xyz - origin, dir), t0, t1);
            let off = origin + dir * along - b.xyz;
            let r = b.w * VF_STIR_RADIUS;
            if s > 0.0 && dot(off, off) < r * r * VF_STIR_REACH * VF_STIR_REACH {
                stirs[stir_count] = vec4(b.xyz, r);
                stir_strength[stir_count] = s;
                stir_count++;
            }
        }
    }

    let g = vf.params.x;
    let sun_phase = phase_hg4pi(dot(dir, frame.to_sun.xyz), g) * HEIGHT_FOG_SUN;
    let sun = frame.sun_color.rgb * sun_phase;
    let ambient = vf_ambient();
    let tile = clamp(vec2<u32>(fuv * vec2(16.0, 9.0)), vec2(0u), vec2(15u, 8u));
    let time = vf.eye.w;
    let steps = max(u32(vf.params.y), 1u);
    let jitter = vf_ign(in.clip.xy);
    // Lights' taps move by a second pattern, unlike the steps'.
    let light_jitter = vf_ign(in.clip.yx + vec2(17.0, 41.0));
    let span = t1 - t0;
    // Long rays through height fog take more of their steps near the eye.
    let curved = march_height && span > 16.0;
    var through = 1.0;
    var light = vec3(0.0);
    for (var k = 0u; k < steps; k++) {
        var ua = (f32(k) + jitter) / f32(steps);
        var ub = min((f32(k) + 1.0 + jitter) / f32(steps), 1.0);
        if curved {
            ua = ua * ua;
            ub = ub * ub;
        }
        let t = t0 + span * ua;
        let dt = span * (ub - ua);
        if dt <= 0.0 {
            continue;
        }
        let p = origin + dir * t;
        // Each medium's extinction, and its albedo times that, lit by
        // what's all round (sigma_ambient) and by direct light (sigma_lit).
        var sigma = 0.0;
        var lit_albedo = vec3(0.0);
        // What lamps light: height fog by its own albedo.
        var lamp_albedo = vec3(0.0);
        var ambient_light = vec3(0.0);
        if march_height {
            let h = vf_height_density(p.y);
            sigma += h;
            lit_albedo += frame.height_fog_color.rgb * h;
            lamp_albedo += height_fog_albedo() * h;
            // Like the height fog worked out further on: its colour is
            // what it looks like away from the sun.
            ambient_light += frame.height_fog_color.rgb * h;
        }
        // The wind's gusts and swirls on top of its steady blow, pushing
        // the wisps about where they are.
        let gusts = (wind_at(p) - vf.wind.xyz) * 0.35;
        for (var j = 0u; j < count; j++) {
            if t < spans[j].x || t > spans[j].y {
                continue;
            }
            let v = vf.volumes[ids[j]];
            let local = (v.to_local * vec4(p, 1.0)).xyz;
            var q = p;
            var clear = 0.0;
            if v.noise.z > 0.5 {
                for (var n = 0u; n < stir_count; n++) {
                    let b = stirs[n];
                    let s = stir_strength[n];
                    let rel = p - b.xyz;
                    // Fog above a body is pushed up and away too: it
                    // reaches further up than across, a chimney through
                    // ground fog.
                    let d = length(vec3(rel.x, select(rel.y, rel.y * VF_STIR_UP, rel.y > 0.0), rel.z));
                    let r = max(b.w, 1e-3);
                    if d < r * VF_STIR_REACH {
                        // Thinned at its heart (`stir_clearing`)...
                        clear += s * (1.0 - smoothstep(r * 0.5, r, d));
                        // ...and the noise read from where the fog came
                        // from: swirled round it and pushed out of it.
                        let ring = s * (1.0 - smoothstep(r * 0.4, r * VF_STIR_REACH, d));
                        let angle = ring * 1.8;
                        let c = cos(angle);
                        let sn = sin(angle);
                        let turned = vec3(rel.x * c - rel.z * sn, rel.y, rel.x * sn + rel.z * c);
                        let out_way = select(vec3(0.0), rel / d, d > 1e-4);
                        q = q + (turned - rel) - out_way * ring * r * 0.5;
                    }
                }
            }
            var inside = v.half.xyz - abs(local);
            var shape = 1.0;
            if v.noise.y > 0.0 {
                var nq = (q - v.drift.xyz * time - gusts) * v.noise.x;
                nq.y += time * 0.03;
                let n = vf_fbm(nq);
                // Thick and thin patches, and a top that billows: it sinks
                // where the noise is low.
                shape = clamp(1.0 + v.noise.y * (n * 2.0 - 1.0) * 1.8, 0.0, 2.0);
                let top = v.half.y - local.y - v.noise.y * (1.0 - n) * v.half.y;
                inside.y = min(inside.y, top);
            }
            let edge = smoothstep(0.0, max(v.half.w, 1e-3), min(inside.x, min(inside.y, inside.z)));
            let density = v.color.w * edge * shape * (1.0 - clamp(clear, 0.0, 1.0));
            sigma += density;
            lit_albedo += v.color.rgb * density;
            lamp_albedo += v.color.rgb * density;
            ambient_light += v.color.rgb * density * ambient;
        }
        if sigma <= 1e-6 {
            continue;
        }
        var direct = sun * vf_sun(p);
        if frame.cloud_color.w > 0.5 {
            direct *= cloud_shadow(p);
        }
        let lamps = vf_lights(p, dir, tile, g, light_jitter, dt);
        let source = ambient_light + lit_albedo * direct + lamp_albedo * lamps;
        // Integrated over the step, so thick fog doesn't overshoot.
        let ext = exp(-sigma * dt);
        light += through * source * (1.0 - ext) / sigma;
        through *= ext;
        if through < 0.002 {
            through = 0.0;
            break;
        }
    }
    out.scatter = vec4(light, through);
    return out;
}
"#;

/// Volumetric fog's blur (across then down, between marched pixels at
/// about the same depth) and its composite over the world (each world pixel
/// from the four nearest marched ones, weighted by depth).
pub const VOLUMETRIC_RESOLVE: &str = r#"
@group(0) @binding(0) var scatter: texture_2d<f32>;
@group(0) @binding(1) var low_depth: texture_2d<f32>;
@group(0) @binding(2) var full_depth: texture_2d<f32>;

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let p = vec2(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0;
    return vec4(p, 0.0, 1.0);
}

// How much a pixel at depth `d` counts towards one at `centre`.
fn alike(d: f32, centre: f32) -> f32 {
    return exp(-abs(d - centre) / (centre * 0.04 + 0.05));
}

fn blur(at: vec2<f32>, step: vec2<i32>) -> vec4<f32> {
    let size = vec2<i32>(textureDimensions(scatter));
    let q = vec2<i32>(at);
    let centre = textureLoad(low_depth, q, 0).r;
    var sum = vec4(0.0);
    var weight = 0.0;
    let taps = array<f32, 4>(1.0, 0.85, 0.55, 0.25);
    for (var i = -3; i <= 3; i++) {
        let p = clamp(q + step * i, vec2(0), size - 1);
        let w = taps[abs(i)] * alike(textureLoad(low_depth, p, 0).r, centre);
        sum += opacity(textureLoad(scatter, p, 0)) * w;
        weight += w;
    }
    return opacity(sum / weight);
}

// Light and what shows through, to light and what's hidden, and back:
// averaged as what's hidden, so where there's no fog it stays exactly none
// (a render target may round 0.99999994 down).
fn opacity(s: vec4<f32>) -> vec4<f32> {
    return vec4(s.rgb, 1.0 - s.a);
}

@fragment
fn fs_blur_x(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    return blur(at.xy, vec2(1, 0));
}

@fragment
fn fs_blur_y(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    return blur(at.xy, vec2(0, 1));
}

// The light the fog adds (rgb) and how much of the world shows through it
// (alpha), blended as world * alpha + rgb.
@fragment
fn fs_composite(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let full = vec2<f32>(textureDimensions(full_depth));
    let low = vec2<i32>(textureDimensions(scatter));
    let centre = textureLoad(full_depth, vec2<i32>(at.xy), 0).r;
    // The 3x3 marched pixels round this one, weighted by a tent a marched
    // pixel and a half wide (smoother than bilinear's, so the steps' grid
    // doesn't show) and by how alike their depths are.
    let f = at.xy / full * vec2<f32>(low) - 0.5;
    let base = vec2<i32>(round(f));
    var sum = vec4(0.0);
    var weight = 0.0;
    var nearest = vec4(0.0);
    var nearest_gap = 1e30;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let p = clamp(base + vec2(x, y), vec2(0), low - 1);
            let s = opacity(textureLoad(scatter, p, 0));
            let d = textureLoad(low_depth, p, 0).r;
            let off = abs(vec2<f32>(base + vec2(x, y)) - f);
            let tent = max(1.0 - off.x / 1.5, 0.0) * max(1.0 - off.y / 1.5, 0.0);
            let w = tent * alike(d, centre) + 1e-6 * tent;
            sum += s * w;
            weight += w;
            let gap = abs(d - centre);
            if gap < nearest_gap {
                nearest_gap = gap;
                nearest = s;
            }
        }
    }
    var result = nearest;
    if weight > 1e-4 {
        result = sum / weight;
    }
    // Where there's no fog, the world is left exactly as it was.
    if all(result <= vec4(0.0)) {
        discard;
    }
    return vec4(max(result.rgb, vec3(0.0)), clamp(1.0 - result.a, 0.0, 1.0));
}
"#;

pub const OCEAN: &str = r#"
// The ocean (ocean.rs): Gerstner waves on a grid round the camera, shaded
// with the frame's sun, sky, shadows and fog (added to the MESH shader).
struct OceanWave {
    wave: vec4<f32>,  // direction x, z; 2 pi / wavelength; phase now
    size: vec4<f32>,  // amplitude, horizontal reach
};

struct Ocean {
    view_projection: mat4x4<f32>,
    inverse: mat4x4<f32>,
    eye: vec4<f32>,      // xyz, seconds
    centre: vec4<f32>,   // the grid's middle x, z; sea level; how far it reaches
    bounds: vec4<f32>,   // min x, min z, max x, max z
    deep: vec4<f32>,     // linear colours
    shallow: vec4<f32>,
    scatter: vec4<f32>,  // linear colour, strength
    foam: vec4<f32>,     // crest amount, shore width
    water: vec4<f32>,    // clarity, refraction, ripples, waves
    wind: vec4<f32>,     // main direction x, z; all the waves' height; floaters
    pixels: vec4<f32>,   // the targets' size, 1 / size
    under: vec4<f32>,    // 1 when the camera sees water from below; the
                         // water's refractive index; caustics; shafts
    absorb: vec4<f32>,   // fading through the water per unit, by channel;
                         // light's fading with depth, as a share of it
    haze: vec4<f32>,     // the water's own colour, linear
    wake: vec4<f32>,     // pieces of wake; seconds a wake lasts
    detail: vec4<f32>,   // 1 for detailed foam; the swell's wavelength;
                         // the wind's strength
    waves: array<OceanWave, 8>,
    // Each floater's centre and rounding; half width and depth, cos and
    // sin of its turn round y.
    floaters: array<vec4<f32>, 32>,
    // Each piece of wake: its newer end x, z and older end x, z; speed,
    // newer end's age, half width, older end's age.
    wakes: array<vec4<f32>, 128>,
};
@group(1) @binding(30) var<uniform> ocean: Ocean;
@group(1) @binding(31) var ocean_behind: texture_2d<f32>;
@group(1) @binding(32) var ocean_depth: OCEAN_DEPTH_TYPE;
@group(1) @binding(33) var ocean_sampler: sampler;

struct OceanOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) grid: vec2<f32>,
};

// How much of a wave (2 pi / wavelength `k`) a grid `spacing` apart can
// show: none below two cells a wavelength. `filter` in ocean.rs.
fn ocean_filter(k: f32, spacing: f32) -> f32 {
    return smoothstep(2.0, 4.0, 6.2831853 / (k * max(spacing, 1e-4)));
}

// Where the waves carry the water at rest over `g`, and how that moves
// with g.x and g.z (the surface's tangents). `reach` is the most the
// waves could bunch the water up: 1 - the Jacobian, at its largest.
struct OceanSurface {
    offset: vec3<f32>,
    dx: vec3<f32>,
    dz: vec3<f32>,
    reach: f32,
};

fn ocean_surface(g: vec2<f32>, spacing: f32) -> OceanSurface {
    var s: OceanSurface;
    s.offset = vec3(0.0);
    s.dx = vec3(1.0, 0.0, 0.0);
    s.dz = vec3(0.0, 0.0, 1.0);
    s.reach = 0.0;
    let count = min(u32(ocean.water.w), 8u);
    for (var i = 0u; i < count; i++) {
        let w = ocean.waves[i];
        let d = w.wave.xy;
        let k = w.wave.z;
        let f = ocean_filter(k, spacing);
        if f <= 0.0 {
            continue;
        }
        let a = w.size.x * f;
        let h = w.size.y * f;
        let theta = k * dot(d, g) + w.wave.w;
        let sn = sin(theta);
        let cs = cos(theta);
        s.offset += vec3(h * d.x * cs, a * sn, h * d.y * cs);
        s.dx += vec3(-h * k * d.x * d.x * sn, a * k * d.x * cs, -h * k * d.x * d.y * sn);
        s.dz += vec3(-h * k * d.x * d.y * sn, a * k * d.y * cs, -h * k * d.y * d.y * sn);
        s.reach += h * k;
    }
    return s;
}

@vertex
fn vs_ocean(@location(0) v: vec3<f32>) -> OceanOut {
    let reach = ocean.centre.w;
    let g = ocean.centre.xy + v.xy * reach;
    let s = ocean_surface(g, v.z * reach);
    var out: OceanOut;
    out.world = vec3(g.x + s.offset.x, ocean.centre.z + s.offset.y, g.y + s.offset.z);
    if ocean.wake.x > 0.5 {
        out.world.y += ocean_wake(out.world.xz).x;
    }
    out.grid = g;
    out.clip = ocean.view_projection * vec4(out.world, 1.0);
    return out;
}

// Small ripples riding the waves, as a slope along x and z: three
// octaves of value noise drifting with the wind, each faded out once a
// pixel is too big for it.
fn ocean_ripples(p: vec2<f32>, t: f32, footprint: f32) -> vec2<f32> {
    let wind = normalize(ocean.wind.xy + vec2(1e-5, 0.0));
    var slope = vec2(0.0);
    var size = 1.6;
    var strength = 0.16;
    for (var i = 0; i < 3; i++) {
        let fi = f32(i);
        let fade = smoothstep(1.0, 3.0, size / footprint);
        if fade > 0.0 {
            let drift = wind * t * (0.9 + fi * 0.5) + vec2(fi * 17.1, fi * 5.3);
            let q = p / size;
            // Stretched across the wind, as wind-blown ripples are.
            let r = vec2(dot(q, wind), dot(q, vec2(-wind.y, wind.x)) * 0.55) - drift / size;
            let e = 0.08;
            let c = cloud_noise(r);
            let gx = cloud_noise(r + vec2(e, 0.0)) - c;
            let gz = cloud_noise(r + vec2(0.0, e)) - c;
            // Back from the stretched frame to the world's x and z.
            let g = vec2(gx, gz * 0.55) / e;
            let world = wind * g.x + vec2(-wind.y, wind.x) * g.y;
            slope += world * (strength * fade);
        }
        size *= 0.45;
        strength *= 0.8;
    }
    return slope;
}

// Lacy foam: a web of bubbly cell walls, warped and broken into patches,
// drifting with the wind, 0..1.
fn ocean_foam_pattern(p: vec2<f32>, t: f32) -> f32 {
    let drift = ocean.wind.xy * t * 0.4;
    let warp = vec2(cloud_noise(p * 0.7 + 3.0), cloud_noise(p * 0.7 - 5.0)) * 1.2;
    let q = p + warp - drift;
    let patches = cloud_noise(p * 0.22 - drift * 0.3);
    // Worley cells: 1 at their middles, so their walls are where it's low.
    let walls = 1.0 - smoothstep(0.08, 0.4, cloud_cells(q * 2.4));
    let small = 1.0 - smoothstep(0.1, 0.45, cloud_cells(q * 5.3 + 3.1));
    let fine = cloud_noise(q * 6.0);
    return clamp(walls * 0.5 + small * 0.35 + fine * 0.2 + (patches - 0.5) * 0.6, 0.0, 1.0);
}

// The depth buffer at pixel `px` of the run (1 where nothing was drawn).
fn ocean_scene_depth(px: vec2<f32>) -> f32 {
    let size = vec2<i32>(ocean.pixels.xy);
    let c = clamp(vec2<i32>(px), vec2(0), size - 1);
    return textureLoad(ocean_depth, c, 0);
}

// The world point at pixel `px` and depth `depth`.
fn ocean_unproject(px: vec2<f32>, depth: f32) -> vec3<f32> {
    let ndc = vec2(px.x * ocean.pixels.z * 2.0 - 1.0, 1.0 - px.y * ocean.pixels.w * 2.0);
    let p = ocean.inverse * vec4(ndc, depth, 1.0);
    return p.xyz / p.w;
}

// How far `p` (x, z) is outside floater `f`'s footprint: a box turned
// round y with rounded corners (`shape`: half width and depth, cos and sin
// of its turn). Negative inside.
fn ocean_footprint(p: vec2<f32>, f: vec4<f32>, shape: vec4<f32>) -> f32 {
    let rel = p - f.xz;
    let local = vec2(rel.x * shape.z - rel.y * shape.w, rel.x * shape.w + rel.y * shape.z);
    let q = abs(local) - shape.xy;
    return length(max(q, vec2(0.0))) + min(max(q.x, q.y), 0.0) - f.w;
}

fn ocean_outside(g: vec2<f32>) -> bool {
    return any(g < ocean.bounds.xy) || any(g > ocean.bounds.zw);
}

// The wakes over world `p` (x, z): how far they raise the water, and
// foam. Each piece of trail leaves foam along it, spreading and thinning
// as it ages; the two arms of a Kelvin wake, 19.5 degrees either side of
// the path (each point passed sends out a ring a third as fast as the
// thing went: the arms are where the rings meet); and, at the newest
// end, foam round the bow.
fn ocean_wake(p: vec2<f32>) -> vec2<f32> {
    let count = min(u32(ocean.wake.x), 64u);
    let life = max(ocean.wake.y, 0.1);
    let sin_a = 0.33333;
    let cos_a = 0.94281;
    var height = 0.0;
    var foam = 0.0;
    for (var i = 0u; i < count; i++) {
        let a = ocean.wakes[i * 2u];
        let b = ocean.wakes[i * 2u + 1u];
        let head = a.xy;
        let along = a.xy - a.zw;
        let len = length(along);
        let speed = b.x;
        let half = b.z;
        // Nothing of this piece reaches further than this.
        let spread = speed * b.w * sin_a + half * 2.5 + 1.0;
        if len < 1e-4 || distance(p, head) > len + spread {
            continue;
        }
        let fwd = along / len;
        let side = vec2(-fwd.y, fwd.x);
        let fast = smoothstep(0.6, 2.5, speed);
        // Churned water along the path.
        let t = clamp(dot(p - a.zw, fwd) / len, 0.0, 1.0);
        let age = mix(b.w, b.y, t);
        let fade = pow(1.0 - clamp(age / life, 0.0, 1.0), 1.5);
        let width = half * (0.7 + 0.35 * age) + 0.1;
        let d = distance(p, a.zw + along * t);
        let churn = (1.0 - smoothstep(width * 0.2, width, d)) * fade * fast;
        foam = max(foam, churn * (0.95 - 0.35 * smoothstep(0.0, 2.0, age)));
        // The Kelvin arms: each end's ring touches them here.
        for (var k = 0; k < 2; k++) {
            let toward = fwd * sin_a + side * (f32(k) * 2.0 - 1.0) * cos_a;
            let ta = head + toward * (speed * b.y * sin_a);
            let tb = a.zw + toward * (speed * b.w * sin_a);
            let e = tb - ta;
            let u = clamp(dot(p - ta, e) / max(dot(e, e), 1e-6), 0.0, 1.0);
            let da = distance(p, ta + e * u);
            let arm_age = mix(b.y, b.w, u);
            let arm_width = 0.12 + 0.06 * arm_age + half * 0.12;
            let arm_fade = pow(1.0 - clamp(arm_age / life, 0.0, 1.0), 2.0) * fast;
            let ridge = exp(-(da * da) / (arm_width * arm_width)) * arm_fade;
            // Smaller waves just inside each arm.
            let inner = exp(-pow((da - arm_width * 2.6) / arm_width, 2.0)) * arm_fade * 0.5;
            height = max(height, (ridge + inner * 0.6) * min(0.04 + speed * 0.03, 0.3));
            foam = max(foam, ridge * 0.5 * smoothstep(0.0, 0.4, arm_age));
        }
        // A curl of foam round the bow, growing with speed.
        if b.y < 0.05 {
            let rel = p - head;
            let r = length(rel);
            let ahead = dot(rel, fwd) / max(r, 1e-3);
            let reach = half * (1.05 + 0.04 * speed);
            let ring = 1.0 - smoothstep(0.0, half * 0.25 + speed * 0.05, abs(r - reach));
            let bow = ring * smoothstep(-0.4, 0.6, ahead) * smoothstep(0.8, 3.0, speed);
            foam = max(foam, bow);
            height = max(height, bow * min(0.05 + speed * 0.02, 0.25));
        }
    }
    return vec2(height, foam);
}

// The height of the waves over world `p` (x, z), above the sea: the
// water there came from elsewhere, found as `height_at` in ocean.rs does.
fn ocean_height(p: vec2<f32>) -> f32 {
    var g = p;
    for (var step = 0; step < 4; step++) {
        let s = ocean_surface(g, 0.0);
        let r = g + s.offset.xz - p;
        let det = s.dx.x * s.dz.z - s.dz.x * s.dx.z;
        if step == 0 || det < 0.1 {
            g -= r;
        } else {
            g -= vec2(s.dz.z * r.x - s.dz.x * r.y, s.dx.x * r.y - s.dx.z * r.x) / det;
        }
    }
    return ocean_surface(g, 0.0).offset.y;
}

// How much light gets through the surface from the air, seen from under
// it along a ray `cos_up` from its normal: none outside Snell's window.
// `snell_window` in ocean.rs.
fn ocean_snell(cos_up: f32) -> f32 {
    let ci = clamp(cos_up, 0.0, 1.0);
    let n1 = ocean.under.y;
    let st = n1 * sqrt(1.0 - ci * ci);
    if st >= 1.0 {
        return 0.0;
    }
    let ct = sqrt(1.0 - st * st);
    let rs = (n1 * ci - ct) / (n1 * ci + ct);
    let rp = (n1 * ct - ci) / (n1 * ct + ci);
    return 1.0 - 0.5 * (rs * rs + rp * rp);
}

// How much of the light from above reaches `y` under the water.
fn ocean_light_at(y: f32) -> vec3<f32> {
    return exp(-ocean.absorb.rgb * ocean.absorb.w * max(ocean.centre.z - y, 0.0));
}

// The water's own colour seen along `dir` at `y`: lit from above, so
// brighter looking up and towards the sun, darker the deeper.
fn ocean_haze(dir: vec3<f32>, y: f32) -> vec3<f32> {
    let l = frame.to_sun.xyz;
    var light = frame.ambient.rgb;
    if frame.env.x > 0.5 {
        light = irradiance(vec3(0.0, 1.0, 0.0));
    }
    light += frame.sun_color.rgb * max(l.y, 0.0) * 0.6;
    let up = mix(0.1, 1.5, pow(clamp(dir.y * 0.5 + 0.5, 0.0, 1.0), 1.6));
    let toward = pow(max(dot(dir, l), 0.0), 8.0) * 0.8;
    return ocean.haze.rgb * light * (up + toward) * ocean_light_at(y);
}

// Caustics: the waves focusing sunlight into a web of bright lines on
// what's under them, drifting, 0 up to about 2.
fn ocean_caustics(p: vec2<f32>, t: f32) -> f32 {
    var c = 0.0;
    let w = normalize(ocean.wind.xy + vec2(1e-5, 0.0));
    for (var i = 0; i < 2; i++) {
        let fi = f32(i);
        let q = p * (0.9 + fi * 0.55) + w * t * (0.4 - fi * 0.75) + vec2(fi * 13.7, fi * 3.1);
        let warp = vec2(cloud_noise(q * 0.7 + t * 0.3), cloud_noise(q * 0.7 - t * 0.25 + 7.0));
        let n = cloud_noise(q * 1.3 + warp * 1.8);
        let ridge = 1.0 - abs(2.0 * n - 1.0);
        c += pow(ridge, 10.0);
    }
    return c;
}

// Shafts of sunlight through the water from `start` along `dir` for
// `reach` units: where the light came down through bright patches of
// the surface (it's traced back up along the sun), fading as it goes.
fn ocean_shafts(start: vec3<f32>, dir: vec3<f32>, reach: f32, t: f32, jitter: f32) -> f32 {
    let l = frame.to_sun.xyz;
    if l.y <= 0.05 {
        return 0.0;
    }
    let steps = 24;
    let length = min(reach, 40.0);
    let sigma = ocean.absorb.g;
    var sum = 0.0;
    for (var i = 0; i < steps; i++) {
        let s = (f32(i) + jitter) / f32(steps) * length;
        let p = start + dir * s;
        let depth = max(ocean.centre.z - p.y, 0.0);
        let q = p.xz + l.xz / l.y * depth;
        let n = cloud_noise(q * 0.3 + ocean.wind.xy * t * 0.12) * 0.65
            + cloud_noise(q * 0.85 - ocean.wind.xy * t * 0.08 + 5.0) * 0.35;
        let beam = smoothstep(0.52, 0.75, n);
        sum += beam * exp(-sigma * s) * ocean_light_at(p.y).g;
    }
    return sum * length / f32(steps);
}

// The surface seen from under it: the sky (and what's over the water)
// squeezed into Snell's window, and outside it the surface a dim mirror
// of the deep.
fn ocean_from_below(world: vec3<f32>, eye: vec3<f32>, normal: vec3<f32>, px: vec2<f32>) -> vec3<f32> {
    let d = normalize(world - eye);
    var up = normal;
    if up.y < 0.0 {
        up = -up;
    }
    let through = ocean_snell(dot(d, up));
    let l = frame.to_sun.xyz;
    var above = vec3(0.0);
    if through > 0.0 {
        var dir = refract(d, -up, ocean.under.y);
        if dot(dir, dir) < 1e-6 {
            dir = d;
        }
        dir = normalize(dir);
        dir.y = abs(dir.y);
        above = frame.ambient.rgb;
        if frame.env.x > 0.5 {
            above = environment(dir);
            if frame.sky_sun.w > 0.5 {
                above += sun_glow(dir);
            }
            if frame.cloud_color.w > 0.5 {
                above = sky_clouds(dir, world, above);
            }
        }
        above += frame.sun_color.rgb * (pow(max(dot(dir, l), 0.0), 400.0) * 8.0);
        // What's over the water there (a hull, an island), bent a little.
        let here = ocean_scene_depth(px);
        if here < 1.0 && ocean_unproject(px, here).y > world.y {
            let q = px + up.xz * ocean.pixels.y * 0.03;
            above = textureSampleLevel(ocean_behind, ocean_sampler, q * ocean.pixels.zw, 0.0).rgb;
        }
    }
    let mirror = ocean_haze(reflect(d, -up), world.y) * 0.85;
    return mix(mirror, above, through);
}

// The most point and spot lights that light one pixel of the water.
const OCEAN_LAMPS: u32 = 16u;

// What the frame's point and spot lights do to the water at `world`: the
// light reaching it (`diffuse`, for what the water and foam scatter back)
// and their glints off the waves (`specular`). Seen by the main camera,
// the lights of its cluster; otherwise the frame's first few. Spots that
// cast shadows shade the water through their shadow maps.
struct OceanLamps {
    diffuse: vec3<f32>,
    specular: vec3<f32>,
};

fn ocean_lamps(world: vec3<f32>, n: vec3<f32>, geometric: vec3<f32>, v: vec3<f32>, px: vec2<f32>, footprint: f32) -> OceanLamps {
    var out: OceanLamps;
    out.diffuse = vec3(0.0);
    out.specular = vec3(0.0);
    let clustered = frame.cluster.z > 0.5 && distance(ocean.eye.xyz, frame.cameras[0].eye.xyz) < 1e-3;
    var first = 0u;
    var count = min(frame.counts.x, OCEAN_LAMPS);
    if clustered {
        let tile = clamp(
            vec2<u32>(px * ocean.pixels.zw * vec2(16.0, 9.0)),
            vec2(0u),
            vec2(15u, 8u),
        );
        let ahead = dot(world - frame.cameras[0].eye.xyz, frame.cluster_axis.xyz);
        let c = clusters[cluster_index(tile, ahead)];
        first = c.x;
        count = min(c.y, OCEAN_LAMPS);
    }
    // Lamps' glints spread wider than the sun's: their paths of light
    // across the waves.
    let a = mix(0.1, 0.22, clamp(footprint * 0.1, 0.0, 1.0));
    let n_v = max(dot(n, v), 1e-3);
    for (var k = 0u; k < count; k++) {
        var index = k;
        if clustered {
            index = cluster_lights[first + k];
        }
        let light = lights[index];
        let to_light = light.position.xyz - world;
        var attenuation = lamp_falloff(light, to_light, 1e-2);
        if attenuation <= 0.0 {
            continue;
        }
        if light.cone.z > 0.5 {
            attenuation *= spot_visibility(light, world, geometric);
        }
        let l = normalize(to_light);
        let radiance = light.color.rgb * attenuation;
        let n_l = max(dot(n, l), 0.0);
        // The water's body takes light in from most ways.
        out.diffuse += radiance * (0.35 + 0.65 * n_l);
        let h = normalize(v + l);
        let glint = d_ggx(max(dot(n, h), 0.0), a) * v_smith(n_v, n_l, a)
            * fresnel(vec3(0.02), max(dot(v, h), 0.0)).x * PI * n_l;
        out.specular += radiance * min(glint, 200.0);
    }
    return out;
}

// What the point and spot lights over or in the water scatter towards
// the eye under it, along `dir` from `eye` for `reach` units: soft cones
// in the murk, dimmed through the water to the eye and from the surface
// down (a light above the water shines in through it).
fn ocean_lamp_glow(eye: vec3<f32>, dir: vec3<f32>, reach: f32, jitter: f32) -> vec3<f32> {
    let count = min(frame.counts.x, OCEAN_LAMPS);
    let sea = ocean.centre.z;
    var sum = vec3(0.0);
    for (var k = 0u; k < count; k++) {
        let light = lights[k];
        let range = light.position.w;
        let to = light.position.xyz - eye;
        let tc = clamp(dot(to, dir), 0.0, reach);
        let near = eye + dir * tc;
        if distance(near, light.position.xyz) >= range {
            continue;
        }
        // Through the water from the eye, and down from the surface (or
        // from the light, if it's under).
        let down = max(min(sea, light.position.y) - near.y, 0.0);
        let clear = exp(-ocean.absorb.rgb * (tc + down));
        sum += lamp_inscatter(light, eye, dir, 0.0, reach, 0.4, 0.0, jitter) * clear;
    }
    return sum * ocean.haze.rgb * ocean.absorb.g * 0.6;
}

// The surface's crest foam a little ahead of `g` along the swell, faded
// by how far: the foam a crest left behind as it rolled on.
fn ocean_bunched(g: vec2<f32>, spacing: f32) -> f32 {
    let s = ocean_surface(g, spacing);
    let j = s.dx.x * s.dz.z - s.dx.z * s.dz.x;
    return clamp((1.0 - j) / max(s.reach, 1e-3), 0.0, 1.0);
}

// Detailed foam: lace and wind-blown streaks at several sizes, foam that
// lingers on the backs of crests after they break and drifts on with the
// water (it's read where the water came from, `g`), and fine bubbles near
// the eye. `bunched` and `crest` are the crest foam's, `footprint` a
// pixel's size on the water. 0..1.
fn ocean_detailed_foam(g: vec2<f32>, t: f32, bunched: f32, crest: f32, footprint: f32, amount: f32) -> f32 {
    let w = normalize(ocean.wind.xy + vec2(1e-5, 0.0));
    let across = vec2(-w.y, w.x);
    let wind = clamp(ocean.detail.z, 0.0, 3.0);
    let lambda = max(ocean.detail.y, 1.0);
    let drift = w * t * (0.3 + 0.25 * wind);
    // Large patches, then streaks along the wind (longer in a stronger
    // one), then lace, then bubbles.
    let patches = cloud_noise(g * (1.2 / lambda) * 6.0 - drift * 0.05);
    let stretch = 1.0 + 2.5 * wind;
    let sq = vec2(dot(g, w) / stretch, dot(g, across)) * 0.9 - vec2(t * 0.15, 0.0);
    let streak = 1.0 - abs(cloud_noise(sq + cloud_noise(g * 0.3) * 0.8) * 2.0 - 1.0);
    let streaks = smoothstep(0.55, 0.95, streak);
    let lace = ocean_foam_pattern(g, t);
    let size = 0.12;
    let near = smoothstep(1.0, 3.0, size / footprint);
    var bubbles = 0.0;
    if near > 0.0 {
        let q = g * (1.0 / size) * 0.35 - drift * 2.0;
        bubbles = (1.0 - smoothstep(0.05, 0.22, cloud_cells(q))) * near;
    }
    // Where crests broke a moment ago: ahead along the swell.
    var past = 0.0;
    let spacing = footprint * 1.5;
    let steps = array<f32, 3>(0.07, 0.16, 0.3);
    let fades = array<f32, 3>(0.85, 0.6, 0.35);
    for (var i = 0; i < 3; i++) {
        past = max(past, ocean_bunched(g + w * steps[i] * lambda, spacing) * fades[i]);
    }
    // A wind breaks crests that aren't as steep (`foam_edge` in
    // ocean_spray.rs, which throws spray off them, must match).
    let edge = 0.9 - amount * 0.8 - 0.08 * wind;
    // Fresh foam right on the crests, broken by the lace.
    let churn = bunched * 0.9 + crest * 0.45 + (lace - 0.5) * 0.5;
    let fresh = smoothstep(edge, edge + 0.12, churn) * smoothstep(0.08, 0.4, lace + bubbles * 0.3);
    // Older foam behind them, thinning into streaks and patches.
    let old_churn = past * 0.95 + (patches - 0.5) * 0.4;
    let left = smoothstep(edge - 0.15, edge + 0.1, old_churn);
    let old = left * mix(0.25, 1.0, streaks) * mix(0.5, 1.0, lace) * 0.75;
    // Faint streaks over the whole sea in a strong wind.
    let thin = smoothstep(0.8, 0.97, streak) * smoothstep(0.35, 0.7, lace);
    let sheet = thin * smoothstep(0.55, 0.9, patches) * smoothstep(0.8, 2.0, wind) * 0.35;
    let foam = max(max(fresh, old), sheet) + bubbles * fresh * 0.25;
    return clamp(foam, 0.0, 1.0) * step(0.001, amount);
}

@fragment
fn fs_ocean(in: OceanOut) -> @location(0) vec4<f32> {
    let footprint = max(length(fwidth(in.grid)), 1e-4);
    // The wakes' foam, and their slope (from how their height changes
    // across the screen).
    var wake = vec2(0.0);
    var wake_slope = vec2(0.0);
    if ocean.wake.x > 0.5 {
        wake = ocean_wake(in.world.xz);
        let dh = vec2(dpdx(wake.x), dpdy(wake.x));
        let ex = dpdx(in.world.xz);
        let ey = dpdy(in.world.xz);
        let det = ex.x * ey.y - ex.y * ey.x;
        if abs(det) > 1e-10 {
            wake_slope = vec2(dh.x * ey.y - dh.y * ex.y, ex.x * dh.y - ey.x * dh.x) / det;
            wake_slope = wake_slope * min(1.0, 1.5 / max(length(wake_slope), 1e-6));
        }
    }
    if ocean_outside(in.grid) {
        discard;
    }
    let eye = ocean.eye.xyz;
    let t = ocean.eye.w;
    let to_eye = eye - in.world;
    let dist = length(to_eye);
    let v = to_eye / max(dist, 1e-4);
    let sea = ocean.centre.z;

    // The waves' own normal, per pixel, and how bunched up they are.
    let s = ocean_surface(in.grid, footprint * 1.5);
    let geometric = normalize(cross(s.dz, s.dx));
    let jacobian = s.dx.x * s.dz.z - s.dx.z * s.dz.x;
    // Ripples, stronger in patches the wind gusts over.
    let gusts = 0.45 + 0.9 * cloud_noise(in.grid * 0.04 + ocean.wind.xy * t * 0.05);
    let ripple = ocean_ripples(in.grid, t, footprint) * (ocean.water.z * gusts);
    var n = normalize(geometric + vec3(-ripple.x, 0.0, -ripple.y));
    if ocean.wake.x > 0.5 {
        n = normalize(n + vec3(-wake_slope.x, 0.0, -wake_slope.y));
    }
    var below = eye.y < in.world.y;
    if ocean.under.x > 0.5 {
        // Seen from under the water where this pixel's bit of the near
        // plane is under the waves.
        let near = ocean_unproject(in.clip.xy, 0.0);
        below = near.y < sea + ocean_height(near.xz);
        if below {
            return vec4(ocean_from_below(in.world, eye, n, in.clip.xy), 1.0);
        }
    }
    if below {
        n = -n;
    }
    let l = frame.to_sun.xyz;
    let n_v = max(dot(n, v), 0.0);
    let reflectance = 0.02 + 0.98 * pow(1.0 - n_v, 5.0);

    // The sun, through shadows and clouds.
    var sun = frame.sun_color.rgb * sun_visibility(in.world, geometric);
    if frame.cloud_color.w > 0.5 {
        sun *= cloud_shadow(in.world);
    }
    var up_light = frame.ambient.rgb;
    if frame.env.x > 0.5 {
        up_light = irradiance(vec3(0.0, 1.0, 0.0));
    }

    // What the surface reflects: the sky (never below the horizon), with
    // the sun's glow and the clouds, or a reflection probe round it.
    var r = reflect(-v, n);
    r.y = abs(r.y);
    var sky = frame.ambient.rgb;
    if frame.env.x > 0.5 {
        // A little blurred: ripples smaller than a pixel spread it.
        sky = mix(environment(r), irradiance(r), 0.25);
        if frame.sky_sun.w > 0.5 {
            sky += sun_glow(r);
        }
        if frame.cloud_color.w > 0.5 {
            sky = sky_clouds(r, in.world, sky);
        }
        sky *= frame.env.y;
    }
    let probe = probe_reflection(in.world, r, 0.05);
    sky = mix(sky, probe.rgb, probe.a);

    // The sun's glint: sharp near, broader far away where a pixel holds
    // many ripples.
    let h = normalize(v + l);
    let n_l = max(dot(n, l), 0.0);
    let a = mix(0.012, 0.09, clamp(footprint * 0.15, 0.0, 1.0));
    let glint_amount = d_ggx(max(dot(n, h), 0.0), a) * v_smith(max(n_v, 1e-3), n_l, a)
        * fresnel(vec3(0.02), max(dot(v, h), 0.0)).x * PI * n_l;
    let glint = sun * min(glint_amount, 600.0);

    // What's under the water: the run so far, bent by the waves, through
    // as much water as the eye looks through.
    let px = in.clip.xy;
    var thick = 1e4;
    var depth_below = 1e4;
    let here = ocean_scene_depth(px);
    var under = in.world - v * 1e4;
    if here < 1.0 {
        let b = ocean_unproject(px, here);
        under = b;
        thick = max(distance(b, eye) - dist, 0.0);
        depth_below = max(in.world.y - b.y, 0.0);
    }
    var uv = px * ocean.pixels.zw;
    var seen_thick = thick;
    if here < 1.0 {
        let bend = n.xz * ocean.water.y * min(thick, 3.0) * ocean.pixels.y * 0.05 / max(dist, 1.0);
        let q = px + bend;
        let there = ocean_scene_depth(q);
        if there < 1.0 {
            let b = ocean_unproject(q, there);
            let behind = distance(b, eye);
            // Only from what's under the water there too.
            if behind > dist {
                uv = q * ocean.pixels.zw;
                seen_thick = behind - dist;
            }
        }
    }
    let seen = textureSampleLevel(ocean_behind, ocean_sampler, uv, 0.0).rgb;
    let clarity = ocean.water.x;
    // Light filtering down into the water, which it scatters back out.
    let lit = up_light * 0.9 + sun * (max(l.y, 0.0) * 0.45);
    let deepness = 1.0 - exp(-depth_below / (clarity * 0.4));
    let body = mix(ocean.shallow.rgb, ocean.deep.rgb, deepness) * lit;
    // Reds go first, then greens: shallows over sand turn turquoise.
    let absorb = (vec3(1.0) - ocean.shallow.rgb * 0.85) * (2.2 / clarity) + vec3(0.01);
    let through = exp(-absorb * seen_thick);
    var water = seen * through + body * (vec3(1.0) - through);

    // Sunlight through the waves: the backs of waves facing away from the
    // sun glow when you look towards it, crests most.
    let amp = ocean.wind.z;
    let crest = clamp((in.world.y - sea) / amp * 0.5 + 0.5, 0.0, 1.0);
    let towards = pow(clamp(dot(v, -l) * 0.5 + 0.5, 0.0, 1.0), 4.0);
    let wave_back = pow(clamp(0.6 - 0.6 * dot(geometric, l) + 0.4 * (1.0 - geometric.y) * 4.0, 0.0, 1.5), 2.0);
    let low_sun = 0.35 + 0.65 * (1.0 - clamp(l.y, 0.0, 1.0));
    let through_crest = towards * wave_back * low_sun * (0.04 + 2.4 * crest * crest);
    let glow = ocean.scatter.rgb * ocean.scatter.w
        * (sun * through_crest + up_light * (0.12 * crest + 0.25 * crest * crest * n_v));
    water += glow;

    // Point and spot lights: light into the water and glints off it.
    var lamp_light = vec3(0.0);
    var lamp_glints = vec3(0.0);
    if frame.counts.x > 0u {
        let lamps = ocean_lamps(in.world, n, geometric, v, in.clip.xy, footprint);
        lamp_light = lamps.diffuse;
        lamp_glints = lamps.specular;
        // A little scattered back from just under the surface in the
        // light's own colour, some through the water's colour, and a
        // glow through the crests.
        let tint = mix(ocean.shallow.rgb, ocean.deep.rgb, deepness * 0.7);
        water += lamp_light * (vec3(0.05) + tint * 0.12 * (vec3(1.0) - through)
            + ocean.scatter.rgb * ocean.scatter.w * 0.12 * crest * crest);
    }

    var color = mix(water, sky, reflectance) + glint + lamp_glints;

    // Foam: on crests where the waves bunch the water up, along shores,
    // round what floats.
    let pattern = ocean_foam_pattern(in.grid, t);
    let bunched = clamp((1.0 - jacobian) / max(s.reach, 1e-3), 0.0, 1.0);
    let amount = ocean.foam.x;
    var foam = 0.0;
    if ocean.detail.x > 0.5 {
        foam = ocean_detailed_foam(in.grid, t, bunched, crest, footprint, amount);
    } else {
        // Bunched-up crests, broken up by the lace, thinning down their backs.
        let churn = bunched * 0.9 + crest * 0.45 + (pattern - 0.5) * 0.5;
        let edge = 0.9 - amount * 0.8;
        let crest_foam = smoothstep(edge, edge + 0.1, churn) * step(0.001, amount);
        // Thinner foam left behind on the backs of the crests.
        let trail = smoothstep(edge - 0.2, edge, churn) * smoothstep(0.55, 0.8, pattern) * 0.45;
        foam = max(crest_foam * smoothstep(0.1, 0.4, pattern), trail) * step(0.001, amount);
    }
    // Round what floats; and what's under the water that belongs to
    // something floating isn't a shore.
    var floating = 0.0;
    let floaters = min(u32(ocean.wind.w), 16u);
    for (var i = 0u; i < floaters; i++) {
        let f = ocean.floaters[i * 2u];
        let shape = ocean.floaters[i * 2u + 1u];
        let size = max(max(shape.x, shape.y) + f.w, 0.2);
        // How far outside its footprint (a rounded box), across the water.
        let d = ocean_footprint(in.world.xz, f, shape);
        let ring = (1.0 - smoothstep(0.0, 0.12 + size * 0.18, d)) * smoothstep(-0.1, 0.0, d);
        let wet = 1.0 - smoothstep(size * 0.5, size * 1.5 + 0.3, abs(f.y - in.world.y));
        foam = max(foam, 0.9 * ring * wet * smoothstep(0.15, 0.55, pattern + ring * 0.35));
        let reach = 1.0 - smoothstep(0.05, 0.3, ocean_footprint(under.xz, f, shape));
        floating = max(floating, reach * (1.0 - smoothstep(size, size * 2.0 + 0.5, abs(f.y - under.y))));
    }
    if ocean.wake.x > 0.5 {
        // Broken into lace, thinning out as it spreads.
        let lace = smoothstep(0.25, 0.65, pattern + wake.y * 0.3);
        foam = max(foam, wake.y * mix(0.25, 1.0, lace));
    }
    let width = ocean.foam.y;
    if here < 1.0 && width > 0.0 {
        let near = (1.0 - smoothstep(0.0, width, depth_below)) * (1.0 - floating);
        let bands = 0.5 + 0.5 * sin(depth_below / width * 11.0 - t * 1.7 + pattern * 4.0);
        let edge = smoothstep(0.7, 0.95, near);
        foam = max(foam, near * (edge + bands * smoothstep(0.45, 0.85, pattern + near * 0.4)));
    }
    foam = clamp(foam, 0.0, 1.0);
    let foam_light = sun * (0.35 + 0.65 * max(dot(geometric, l), 0.0)) + up_light + lamp_light;
    color = mix(color, vec3(0.9, 0.94, 0.95) * foam_light, foam);

    return vec4(fogged(color, in.world, eye, 0.0), 1.0);
}

// The whole run seen from under the water, over the screen.
struct UnderOut {
    @builtin(position) clip: vec4<f32>,
};

@vertex
fn vs_underwater(@builtin(vertex_index) i: u32) -> UnderOut {
    let uv = vec2(f32((i << 1u) & 2u), f32(i & 2u));
    var out: UnderOut;
    out.clip = vec4(uv * 2.0 - 1.0, 0.0, 1.0);
    return out;
}

// Each pixel whose bit of the near plane is under the waves: what's
// there, dimmed by how deep it is and lit by caustics, seen through the
// water's blue-green by how far away it is, with shafts of sunlight. The
// rest are left as they were, but for the meniscus where the surface
// crosses the near plane.
@fragment
fn fs_underwater(in: UnderOut) -> @location(0) vec4<f32> {
    let px = in.clip.xy;
    let t = ocean.eye.w;
    let sea = ocean.centre.z;
    let size = vec2<i32>(ocean.pixels.xy);
    let seen = textureLoad(ocean_behind, clamp(vec2<i32>(px), vec2(0), size - 1), 0).rgb;
    let near = ocean_unproject(px, 0.0);
    let line = near.y - (sea + ocean_height(near.xz));
    let line_width = max(fwidth(line), 1e-7);
    let depth = ocean_scene_depth(px);
    let hit = ocean_unproject(px, depth);
    let facing = normalize(cross(dpdy(hit), dpdx(hit)));
    var color = seen;
    if line < 0.0 {
        let to = hit - near;
        let dist = length(to);
        let dir = to / max(dist, 1e-5);
        let l = frame.to_sun.xyz;
        if depth < 1.0 {
            let under = sea + ocean_height(hit.xz) - hit.y;
            if under > 0.05 {
                // Light fades with depth; caustics where it's focused,
                // traced back up along the sun.
                let q = hit.xz + l.xz / max(l.y, 0.2) * under;
                var n = facing;
                if dot(n, dir) > 0.0 {
                    n = -n;
                }
                let lit = max(dot(n, l), 0.0) * smoothstep(0.0, 0.3, l.y);
                let caustic = ocean_caustics(q, t) * lit * ocean.under.z * smoothstep(0.05, 0.8, under);
                color = seen * ocean_light_at(hit.y) * (1.0 + caustic * 1.6);
            }
        }
        let through = exp(-ocean.absorb.rgb * dist);
        let at = near.y + dir.y * min(dist, 0.5 / max(ocean.absorb.g, 1e-3));
        color = color * through + ocean_haze(dir, at) * (vec3(1.0) - through);
        if ocean.under.w > 0.0 {
            let jitter = 0.5 + (fract(52.9829189 * fract(dot(px, vec2(0.06711056, 0.00583715)))) - 0.5) * 0.3;
            let shafts = ocean_shafts(near, dir, dist, t, jitter);
            let toward = 0.4 + 1.6 * pow(max(dot(dir, l), 0.0), 4.0);
            color += frame.sun_color.rgb * ocean.haze.rgb * (shafts * toward * 0.22 * ocean.under.w);
        }
        if frame.counts.x > 0u {
            let jitter = fract(52.9829189 * fract(dot(px, vec2(0.00583715, 0.06711056))));
            color += ocean_lamp_glow(near, dir, min(dist, 80.0), jitter);
        }
    }
    // The meniscus: a thin dark line where the surface crosses the near
    // plane, a little brighter just under it.
    let across = line / line_width;
    let meniscus = 1.0 - smoothstep(0.5, 2.0, abs(across));
    let lip = (1.0 - smoothstep(0.0, 4.0, abs(across + 3.0))) * 0.15;
    color = mix(color, color * 0.3, meniscus * 0.85) + ocean.haze.rgb * lip;
    return vec4(color, 1.0);
}

// The water's depth alone, after its colour: what's drawn later is hidden
// behind it.
@fragment
fn fs_ocean_depth(in: OceanOut) -> @location(0) vec4<f32> {
    if ocean_outside(in.grid) {
        discard;
    }
    return vec4(0.0);
}
"#;

/// Volumetric clouds' march (clouds.rs), added to the `MESH` shader for its
/// frame, environment and the clouds' noise: each pixel at half size
/// follows its view ray through the cloud layer, up to the frame's depth.
pub const CLOUDS: &str = r#"
struct VcPass {
    info: vec4<f32>, // the depth the sky is cleared to, the divisor
};
@group(1) @binding(0) var<uniform> vc: VcPass;
@group(1) @binding(1) var vc_depth: texture_2d<f32>;

// The planet's radius, in layer heights: the layer curves down to the
// horizon, so rays along it end.
const VC_PLANET: f32 = 200.0;
const VC_MIN_STEPS: f32 = 24.0;
const VC_MAX_STEPS: f32 = 96.0;
// The longest stretch of the layer a ray marches, in layer thicknesses.
const VC_MAX_SPAN: f32 = 14.0;
const VC_LIGHT_STEPS: i32 = 6;
// How bright the light the clouds scatter is.
const VC_SUN: f32 = 1.6;
const VC_AMBIENT: f32 = 0.9;

struct VcOut {
    @location(0) scatter: vec4<f32>,
    @location(1) depth: vec4<f32>,
};

@vertex
fn vs_clouds(@builtin(vertex_index) i: u32) -> SkyOut {
    return whole_view(i);
}

fn vc_ign(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2(0.06711056, 0.00583715))));
}

// Where a ray from `alt` above a planet of radius `r`, rising by `dir_y`
// a unit, meets the sphere `shell` above it: near and far distances, or
// near > far if it misses. Worked out round the difference in heights, so
// it holds for a planet thousands of units across.
fn vc_shell(alt: f32, r: f32, dir_y: f32, shell: f32) -> vec2<f32> {
    let b = (r + alt) * dir_y;
    let c = (alt - shell) * (2.0 * r + alt + shell);
    let disc = b * b - c;
    if disc < 0.0 {
        return vec2(1.0, -1.0);
    }
    let s = sqrt(disc);
    return vec2(-b - s, -b + s);
}

// How high `p` is above the planet whose surface is y = 0 under `eye`.
fn vc_altitude(p: vec3<f32>, eye: vec3<f32>, r: f32) -> f32 {
    let x = p.xz - eye.xz;
    let across = dot(x, x);
    let k = across + p.y * (2.0 * r + p.y);
    return k / (sqrt(across + (r + p.y) * (r + p.y)) + r);
}

// Henyey-Greenstein's two lobes: forward for silver linings round the
// sun, a little back the other way. `g` shrinks for scattered octaves.
fn vc_phase(c: f32, g: f32) -> f32 {
    return mix(phase_hg4pi(c, 0.6 * g), phase_hg4pi(c, -0.25 * g), 0.4);
}

// How much cloud lies between `p` and the light along `l`: six growing
// steps (the near ones with the detail), in optical depth.
fn vc_light_depth(p: vec3<f32>, l: vec3<f32>, eye: vec3<f32>, r: f32, lod: f32) -> f32 {
    let base = frame.clouds.z;
    let thick = frame.clouds_shape.x;
    var depth = 0.0;
    var s = 0.0;
    var step = thick * 0.06;
    for (var j = 0; j < VC_LIGHT_STEPS; j++) {
        let q = p + l * (s + step * 0.5);
        let h = (vc_altitude(q, eye, r) - base) / thick;
        if h < 0.0 || h > 1.0 {
            break;
        }
        let w = vc_weather(q.xz);
        var d = vc_shape(q, h, w, lod + f32(j) * 0.5);
        if j < 2 && d > 0.0 {
            d = vc_erode(d, q, h, 1.0, lod);
        }
        depth += d * step;
        s += step;
        step *= 1.7;
    }
    return depth * vc_extinction() * 0.8;
}

// The detail noise eating into cloud `d` at `p`: wisps low in the layer,
// billows higher up; `fade` takes it away far off.
fn vc_erode(d: f32, p: vec3<f32>, h: f32, fade: f32, lod: f32) -> f32 {
    let t = frame.clouds_move.w;
    let q = (p + vec3(frame.clouds_move.x, -t * 1.2, frame.clouds_move.y))
        * (frame.clouds.w / VC_DETAIL_TILE);
    let n = textureSampleLevel(cloud_detail, cloud_sampler, q, lod).r;
    let m = mix(n, 1.0 - n, clamp(h * 5.0, 0.0, 1.0)) * 0.55 * fade;
    return clamp((d - m) / (1.0 - m), 0.0, 1.0);
}

// The sky the clouds are seen against, as fs_sky draws it.
fn vc_sky(dir: vec3<f32>) -> vec3<f32> {
    var color = environment(dir);
    if frame.sky_sun.w > 0.5 {
        color += sun_glow(dir);
    }
    return color;
}

@fragment
fn fs_clouds(in: SkyOut) -> VcOut {
    var out: VcOut;
    out.scatter = vec4(0.0, 0.0, 0.0, 1.0);
    let full = vec2<i32>(textureDimensions(vc_depth));
    let uv = in.ndc * vec2(0.5, -0.5) + 0.5;
    let at = clamp(vec2<i32>(uv * vec2<f32>(full)), vec2(0), full - 1);
    let ahead = textureLoad(vc_depth, at, 0).r;
    out.depth = vec4(ahead, 0.0, 0.0, 0.0);

    // The view ray, from the near plane (which holds for orthographic
    // cameras too).
    let eye = frame.sky_eye.xyz;
    let near4 = frame.sky_inverse * vec4(in.ndc, 0.0, 1.0);
    let far4 = frame.sky_inverse * vec4(in.ndc, 1.0, 1.0);
    let origin = near4.xyz / near4.w;
    let dir = normalize(far4.xyz / far4.w - origin);
    let c0 = frame.sky_inverse * vec4(0.0, 0.0, 0.0, 1.0);
    let c1 = frame.sky_inverse * vec4(0.0, 0.0, 1.0, 1.0);
    let forward = normalize(c1.xyz / c1.w - c0.xyz / c0.w);
    // How far a marched pixel spans, in radians: what the noise's mip
    // level and the detail's fade go by.
    let low = vec2<f32>((full + vec2(i32(vc.info.y) - 1)) / vec2(i32(vc.info.y)));
    let side4 = frame.sky_inverse * vec4(in.ndc + vec2(2.0 / low.x, 0.0), 1.0, 1.0);
    let cone = length(normalize(side4.xyz / side4.w - origin) - dir);

    let base = frame.clouds.z;
    let thick = max(frame.clouds_shape.x, 1.0);
    let top = base + thick;
    let r = VC_PLANET * max(base, 1.0);
    let alt = origin.y;
    var t0 = 0.0;
    var t1 = -1.0;
    let lower = vc_shell(alt, r, dir.y, base);
    let upper = vc_shell(alt, r, dir.y, top);
    if alt < base {
        t0 = lower.y;
        t1 = upper.y;
    } else if alt <= top {
        t1 = select(upper.y, lower.x, lower.x <= lower.y && lower.x > 0.0);
    } else if upper.x <= upper.y && upper.x > 0.0 {
        t0 = upper.x;
        t1 = select(upper.y, lower.x, lower.x <= lower.y && lower.x > 0.0);
    }
    if alt >= 0.0 {
        let ground = vc_shell(alt, r, dir.y, 0.0);
        if ground.x <= ground.y && ground.x > 0.0 {
            t1 = min(t1, ground.x);
        }
    }
    // Stop at what's drawn in front (the sky is cleared to far away).
    if ahead < vc.info.x * 0.999 {
        let along = max(dot(dir, forward), 1e-4);
        t1 = min(t1, (ahead - dot(origin - eye, forward)) / along);
    }
    t1 = min(t1, t0 + thick * VC_MAX_SPAN);
    if t1 <= t0 {
        return out;
    }

    let span = t1 - t0;
    let n = clamp(ceil(span / (thick / 16.0)), VC_MIN_STEPS, VC_MAX_STEPS);
    let dt = span / n;
    var t = t0 + dt * vc_ign(in.clip.xy);
    let l = normalize(frame.to_sun.xyz);
    let c = dot(dir, l);
    // Below the horizon the planet shades the light.
    let sun = frame.sun_color.rgb * VC_SUN * smoothstep(-0.12, 0.0, l.y);
    let ambient_top = irradiance(vec3(0.0, 1.0, 0.0)) * VC_AMBIENT;
    let ambient_bottom = (irradiance(vec3(0.0, -1.0, 0.0)) * 0.45
        + irradiance(vec3(0.0, 1.0, 0.0)) * 0.15) * VC_AMBIENT;
    // A day-night sky's sunset glow lights their undersides.
    var glow = vec3(0.0);
    if frame.sky_sun.w > 0.5 {
        let towards = max(dot(dir, frame.sky_sun.xyz), 0.0);
        glow = frame.sky_glow.rgb * (0.05 + 0.95 * pow(towards, 6.0)) * 0.35;
    }
    let k = vc_extinction();
    let shape_texel = VC_SHAPE_TILE / (frame.clouds.w * 128.0);
    let detail_texel = VC_DETAIL_TILE / (frame.clouds.w * 32.0);

    var through = 1.0;
    var light = vec3(0.0);
    var weighted_t = 0.0;
    var weight = 0.0;
    for (var i = 0.0; i < n; i += 1.0) {
        let p = origin + dir * t;
        let h = (vc_altitude(p, eye, r) - base) / thick;
        t += dt;
        if h < 0.0 || h > 1.0 {
            continue;
        }
        let w = vc_weather(p.xz);
        if w.x <= 0.0 {
            continue;
        }
        let footprint = (t - dt) * cone;
        let lod = max(log2(max(footprint / shape_texel, 1.0)), 0.0);
        var d = vc_shape(p, h, w, lod);
        if d <= 0.0 {
            continue;
        }
        let detail_lod = max(log2(max(footprint / detail_texel, 1.0)), 0.0);
        let fade = 1.0 - smoothstep(1.0, 3.0, detail_lod);
        d = vc_erode(d, p, h, fade, detail_lod);
        if d <= 0.0 {
            continue;
        }
        let sigma = d * k;
        let depth = vc_light_depth(p, l, eye, r, lod);
        // Beer-Lambert towards the light over a few octaves of scattering,
        // each reaching further in, softer and less forward.
        var scatter = 0.0;
        var a = 1.0;
        var b = 1.0;
        var g = 1.0;
        for (var o = 0; o < 3; o++) {
            scatter += a * exp(-depth * b) * vc_phase(c, g);
            a *= 0.5;
            b *= 0.3;
            g *= 0.5;
        }
        // Powder: thin cloud facing away from the light is darker than
        // its inside, which light has scattered through.
        let powder = 1.0 - exp(-2.0 * (sigma * thick * 0.08 + depth));
        scatter *= mix(powder, 1.0, 0.35 + 0.65 * max(c, 0.0));
        let ambient = mix(ambient_bottom, ambient_top, h * h) * mix(0.4, 1.0, exp(-depth * 0.4));
        let source = sun * scatter + ambient + glow * (1.0 - h);
        let lost = exp(-sigma * dt);
        let part = through * (1.0 - lost);
        light += source * part;
        weighted_t += (t - dt) * part;
        weight += part;
        through *= lost;
        if through < 0.01 {
            through = 0.0;
            break;
        }
    }
    if weight <= 0.0 {
        return out;
    }
    light *= frame.cloud_color.rgb;
    // Far clouds fade into the sky behind them, and into height fog.
    let opacity = 1.0 - through;
    let distance = weighted_t / weight;
    let haze = 1.0 - exp(-distance / (max(base - eye.y, thick) * 14.0));
    light = mix(light, vc_sky(dir) * opacity, clamp(haze * 0.95, 0.0, 1.0));
    if frame.height_fog.w > 0.5 {
        let fog = height_fog_depth(eye.y, dir.y, frame.height_fog_range.x, distance);
        let clear = exp(-fog);
        light = light * clear + height_fog_light(dir) * opacity * (1.0 - clear);
    }
    out.scatter = vec4(light, through);
    return out;
}
"#;

/// Decals (`decals.rs`): each decal's box over the opaque meshes already
/// drawn in a run, shading its material where the run's surfaces are
/// inside the box. Added after the `MESH` shader, whose frame and material
/// bindings, lighting and fog it uses. `DECAL_DEPTH_TYPE` and
/// `DECAL_SAMPLE` are replaced for a single or multisampled depth.
pub const DECAL: &str = r#"
struct Decal {
    model: mat4x4<f32>,
    inverse: mat4x4<f32>,
    color: vec4<f32>,   // linear tint, alpha times opacity
    params: vec4<f32>,  // cos where the angle fade ends, starts; draw distance; camera
    lights: vec4<u32>,  // its own nearest lights, as an instance's
};
@group(2) @binding(1) var<storage, read> decals: array<Decal>;
// Each camera's clip space back to the world.
@group(2) @binding(2) var<uniform> decal_views: array<mat4x4<f32>, 16>;
@group(2) @binding(3) var decal_depth: DECAL_DEPTH_TYPE;

// The box's 12 triangles, counter-clockwise from outside; corner bits
// are x, y, z (set: +0.5).
var<private> DECAL_CORNERS: array<u32, 36> = array<u32, 36>(
    5u, 1u, 3u, 5u, 3u, 7u,  0u, 4u, 6u, 0u, 6u, 2u,
    6u, 7u, 3u, 6u, 3u, 2u,  0u, 1u, 5u, 0u, 5u, 4u,
    4u, 5u, 7u, 4u, 7u, 6u,  1u, 0u, 2u, 1u, 2u, 3u,
);

struct DecalOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) @interpolate(flat) index: u32,
};

@vertex
fn vs_decal(@builtin(vertex_index) v: u32, @builtin(instance_index) n: u32) -> DecalOut {
    let d = decals[n];
    var k = v;
    // A mirrored box is inside out: its triangles go the other way round.
    if determinant(d.model) < 0.0 {
        let r = v % 3u;
        if r == 1u {
            k = v + 1u;
        } else if r == 2u {
            k = v - 1u;
        }
    }
    let c = DECAL_CORNERS[k];
    let corner = vec3(f32(c & 1u), f32((c >> 1u) & 1u), f32((c >> 2u) & 1u)) - vec3(0.5);
    var out: DecalOut;
    out.clip = frame.cameras[u32(d.params.w)].view_projection * d.model * vec4(corner, 1.0);
    out.index = n;
    return out;
}

// The surface at pixel `p` (sample `s`) in the world, and its depth (1:
// nothing there).
fn decal_world(p: vec2<i32>, s: u32, inverse: mat4x4<f32>) -> vec4<f32> {
    let size = vec2<i32>(textureDimensions(decal_depth));
    let at = clamp(p, vec2(0), size - 1);
    let depth = textureLoad(decal_depth, at, DECAL_SAMPLE);
    let uv = (vec2<f32>(at) + 0.5) / vec2<f32>(size);
    let w = inverse * vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    return vec4(w.xyz / w.w, depth);
}

// How much is left at `z` along the box's depth: fading towards both ends.
// As `edge_fade` in decals.rs.
fn decal_edge(z: f32) -> f32 {
    return 1.0 - smoothstep(0.4, 0.5, abs(z));
}

// The one of two steps from `here` to a neighbour on either side that
// stays on its surface: the shorter.
fn decal_step(here: vec3<f32>, before: vec3<f32>, after: vec3<f32>) -> vec3<f32> {
    let a = after - here;
    let b = here - before;
    return select(b, a, dot(a, a) < dot(b, b));
}

// A Lit surface's light at `world` as the MESH shader works it out, the
// decal's lights standing in for an instance's.
fn decal_lit(world: vec3<f32>, geometry: vec3<f32>, n: vec3<f32>, eye: vec3<f32>,
             base: vec3<f32>, metallic: f32, smoothness: f32, camera: u32,
             at: vec2<f32>, own: vec4<u32>) -> vec3<f32> {
    let v = normalize(eye - world);
    let perceptual = 1.0 - smoothness;
    let a = max(perceptual * perceptual, 0.002);
    let diffuse = base * (1.0 - metallic);
    let f0 = mix(vec3(0.04), base, metallic);
    var sun = frame.sun_color.rgb * sun_visibility(world, geometry);
    if frame.cloud_color.w > 0.5 {
        sun *= cloud_shadow(world);
    }
    var color = shade(n, v, frame.to_sun.xyz, sun, diffuse, f0, a);
    let clustered = frame.cluster.z > 0.5 && camera == 0u;
    var first = 0u;
    var count = 8u;
    if clustered {
        let tile = clamp(vec2<u32>(at / frame.cluster.xy * vec2(16.0, 9.0)), vec2(0u), vec2(15u, 8u));
        let ahead = dot(world - frame.cameras[0].eye.xyz, frame.cluster_axis.xyz);
        let c = clusters[cluster_index(tile, ahead)];
        first = c.x;
        count = c.y;
    }
    for (var k = 0u; k < count; k++) {
        var index = 0u;
        if clustered {
            index = cluster_lights[first + k] + 1u;
        } else {
            index = (own[k / 2u] >> (16u * (k % 2u))) & 0xFFFFu;
        }
        if index == 0u {
            break;
        }
        let light = lights[index - 1u];
        let to_light = light.position.xyz - world;
        let d2 = max(dot(to_light, to_light), 1e-4);
        let l = to_light * inverseSqrt(d2);
        let r2 = light.position.w * light.position.w;
        let window = clamp(1.0 - (d2 / r2) * (d2 / r2), 0.0, 1.0);
        var attenuation = window * window / d2;
        if light.direction.w > 0.5 {
            attenuation *= smoothstep(light.cone.x, light.cone.y, dot(-l, light.direction.xyz));
        }
        if light.cone.z > 0.5 && attenuation > 0.0 {
            attenuation *= spot_visibility(light, world, geometry);
        }
        color += shade(n, v, l, light.color.rgb * attenuation, diffuse, f0, a);
    }
    let n_v = max(dot(n, v), 1e-4);
    let specular = env_brdf(f0, perceptual, n_v);
    let r = reflect(-v, n);
    var ambient = frame.ambient.rgb;
    var seen = frame.ambient.rgb;
    var strength = 1.0;
    if frame.env.x > 0.5 {
        ambient = irradiance(n);
        seen = mix(environment(r), irradiance(r), perceptual);
        if has_panorama() {
            seen = panorama_at(r, perceptual * max(frame.env_panorama.x - 1.0, 0.0));
        }
        strength = frame.env.y;
    }
    let probe = probe_reflection(world, r, perceptual);
    seen = mix(seen, probe.rgb, probe.a);
    strength = mix(strength, 1.0, probe.a);
    return color + ambient * diffuse + seen * specular * strength;
}

@fragment
fn fs_decal(in: DecalOut) -> @location(0) vec4<f32> {
    let s = 0u;
    let d = decals[in.index];
    let camera = u32(d.params.w);
    let inverse = decal_views[camera];
    let p = vec2<i32>(in.clip.xy);
    let here = decal_world(p, s, inverse);
    if here.w >= 1.0 {
        discard;
    }
    let world = here.xyz;
    let local = (d.inverse * vec4(world, 1.0)).xyz;
    if any(abs(local) > vec3(0.5)) {
        discard;
    }
    // The surface's normal and a pixel's step across it, from whichever
    // neighbours either way are on the same surface.
    let dx = decal_step(world, decal_world(p - vec2(1, 0), s, inverse).xyz,
        decal_world(p + vec2(1, 0), s, inverse).xyz);
    let dy = decal_step(world, decal_world(p - vec2(0, 1), s, inverse).xyz,
        decal_world(p + vec2(0, 1), s, inverse).xyz);
    let eye = frame.cameras[camera].eye.xyz;
    var n = normalize(cross(dy, dx));
    if dot(n, eye - world) < 0.0 {
        n = -n;
    }
    // Faded towards the box's ends, where the surface turns away from the
    // projector (its +z is back towards it), and far off.
    let back = normalize(d.model[2].xyz);
    var fade = decal_edge(local.z) * smoothstep(d.params.x, d.params.y, dot(n, back));
    if d.params.z > 0.0 {
        fade *= 1.0 - smoothstep(d.params.z * 0.9, d.params.z, length(world - eye));
    }
    if fade <= 0.0 {
        discard;
    }
    // Into the image: u along the box's x, v down its y.
    let scale = material.uv.xy;
    let uv = vec2(local.x + 0.5, 0.5 - local.y) * scale + material.uv.zw;
    let gx = (d.inverse * vec4(dx, 0.0)).xy * vec2(1.0, -1.0) * scale;
    let gy = (d.inverse * vec4(dy, 0.0)).xy * vec2(1.0, -1.0) * scale;
    let base = textureSampleGrad(base_map, material_sampler, uv, gx, gy)
        * material.base_color * vec4(d.color.rgb, 1.0);
    if material.params.z > 0.0 && base.a < material.params.z {
        discard;
    }
    let alpha = clamp(base.a * d.color.a * fade, 0.0, 1.0);
    let glow = material.emission.rgb * textureSampleGrad(emission_map, material_sampler, uv, gx, gy).rgb;
    if material.params.w > 0.5 {
        return vec4(fogged(base.rgb + glow, world, eye, 0.0), alpha);
    }
    var shading = n;
    if material.normal.y > 0.5 {
        // Tangent space: x along the box's x, y up its y, z out of the
        // surface.
        let t = normalize(d.model[0].xyz - n * dot(n, d.model[0].xyz));
        let b = cross(n, t) * sign(dot(cross(n, t), d.model[1].xyz) + 1e-6);
        var m = textureSampleGrad(normal_map, material_sampler, uv, gx, gy).xyz * 2.0 - 1.0;
        m = vec3(m.xy * material.normal.x, m.z);
        shading = normalize(t * m.x + b * m.y + n * m.z);
    }
    let lit = decal_lit(world, n, shading, eye, base.rgb, material.params.x, material.params.y,
        camera, in.clip.xy, d.lights);
    return vec4(fogged(lit + glow, world, eye, 0.0), alpha);
}
"#;
