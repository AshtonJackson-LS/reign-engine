//! Materials for 3D meshes: what a `*.material.ron` file holds.
//!
//! Modelled on Unity's URP Lit and Unlit shaders: a base colour and map,
//! a normal map, metallic and smoothness (and a map of both), an occlusion
//! map, emission (and its map), alpha clipping and UV tiling. Every field
//! has a default, so a file only needs what it changes:
//!
//! ```ron
//! (base_map: "6b1f0c...", smoothness: 0.8, tiling: (2.0, 2.0))
//! ```
//!
//! # How the maps combine with the values
//!
//! Every map is sampled at the same UV (`uv * tiling + offset`), and a map
//! that isn't set counts as white, so each rule below gives the plain
//! value without one. `base_map` and `emission_map` hold sRGB colours;
//! `normal_map`, `metallic_map` and `occlusion_map` hold linear data.
//!
//! - **Base colour**: `base_color × base_map` (RGBA).
//! - **Metallic and smoothness** from `metallic_map` (`m`), by
//!   [`MetallicChannels`]:
//!   - `Urp`: `metallic × m.r` and `smoothness × m.a`.
//!   - `Gltf`: `metallic × m.b`, and roughness `(1 - smoothness) × m.g`,
//!     so smoothness `1 - (1 - smoothness) × m.g`. Here `smoothness` is
//!     `1 - roughnessFactor`, so this is exactly glTF's
//!     `roughnessFactor × texture.g`.
//!
//!   URP replaces the sliders with the map; multiplying is glTF's rule, and
//!   gives URP's result with the sliders at 1.
//! - **Occlusion**: `1 + occlusion_strength × (occlusion_map.r - 1)` (glTF's
//!   and URP's rule: strength 0 is no occlusion, 1 the map as is), which
//!   darkens indirect light only (ambient and reflections), not the lights.
//! - **Emission**: `emission × emission_intensity × emission_map.rgb`
//!   (colours made linear), added after lighting. A map with the default
//!   black `emission` shows nothing.
//!
//! - **Wind**: with `wind: Some((...))`, every model drawn with the material
//!   sways in the scene's wind about its object's origin, like the wind
//!   on Unity's foliage shaders: see [`MaterialWind`]. A `WindSway`
//!   component on the object (or one above it) overrides it.
//!
//! Textures are referenced by GUID like every other asset reference, so
//! `reign-assets check` (and `--check`) report a material whose texture is
//! gone. Materials are presentation only.

use serde::{Deserialize, Serialize};

use crate::{Asset, AssetError, AssetKind, Guid, Handle, Meta, Texture};

/// Which shader draws the material.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MaterialShader {
    /// Shaded by the scene's lights.
    #[default]
    Lit,
    /// The base colour as is, ignoring lights.
    Unlit,
}

/// How the material covers what is behind it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Surface {
    /// Hides what is behind it (alpha only matters for `alpha_clip`).
    #[default]
    Opaque,
    /// Blended over what is behind it by its alpha.
    Transparent,
}

/// Which channels of a [`Material::metallic_map`] hold metallic and
/// smoothness (or roughness). See the [module docs](self) for the maths.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MetallicChannels {
    /// Unity URP's Metallic Map: red is metallic, alpha is smoothness.
    #[default]
    Urp,
    /// glTF's `metallicRoughnessTexture`: blue is metallic, green is
    /// roughness (1 - smoothness).
    Gltf,
}

/// Which of a model's corners sway how much in the wind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WindMask {
    /// From the shape: corners bend more the higher they are above the
    /// pivot and flutter more the farther they are from the trunk.
    #[default]
    Auto,
    /// The vertex colours' red channel (0 still to 1 free) scales the
    /// flutter, as many model packs paint it.
    Red,
    Green,
    Blue,
    Alpha,
    /// The whole model leans as one, without flutter.
    Rigid,
}

/// How models drawn with a material sway in the wind (see the
/// [module docs](self)). Every field has a default.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MaterialWind {
    /// How far the trunk bends: 1 is a tree in a breeze, 2 a grass clump.
    pub bend: f32,
    /// How much leaves and tips flutter: 1 is a light shiver, 0 none.
    pub flutter: f32,
    /// 0 to 1: stiffer plants rock more slowly and less far.
    pub stiffness: f32,
    pub mask: WindMask,
    /// How tall the plants are, in the model's units; 0 measures each
    /// model.
    pub height: f32,
    /// Pushed aside by what moves through it (`FoliageBender`s and moving
    /// bodies), like interactive grass.
    pub interactive: bool,
}

impl Default for MaterialWind {
    fn default() -> Self {
        MaterialWind {
            bend: 1.0,
            flutter: 1.0,
            stiffness: 0.5,
            mask: WindMask::Auto,
            height: 0.0,
            interactive: false,
        }
    }
}

/// A material: a `*.material.ron` file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Material {
    pub shader: MaterialShader,
    pub surface: Surface,
    /// Red, green, blue (sRGB) and alpha, 0 to 255, multiplied with the
    /// base map.
    pub base_color: [u8; 4],
    /// The colour texture; none for plain `base_color`.
    pub base_map: Handle<Texture>,
    /// A tangent-space normal map, green up; none for flat.
    pub normal_map: Handle<Texture>,
    /// 0 (dielectric) to 1 (metal); multiplied by the `metallic_map`'s
    /// metallic channel when there is one.
    pub metallic: f32,
    /// 0 (rough) to 1 (mirror). With a `metallic_map` it scales the map:
    /// `Urp` channels give smoothness `smoothness × map.a`; `Gltf` channels
    /// give roughness `(1 - smoothness) × map.g`.
    pub smoothness: f32,
    /// Metallic and smoothness (or roughness) packed in one linear texture,
    /// laid out as `metallic_channels` says; none for the plain values.
    pub metallic_map: Handle<Texture>,
    /// Which channels of `metallic_map` are metallic and smoothness.
    pub metallic_channels: MetallicChannels,
    /// Ambient occlusion in the red channel (any channel of a greyscale
    /// map), linear; it darkens indirect light only. None for no occlusion.
    pub occlusion_map: Handle<Texture>,
    /// 0 (no occlusion) to 1 (the map as is): occlusion is
    /// `1 + occlusion_strength × (map.r - 1)`.
    pub occlusion_strength: f32,
    /// Light the surface gives off, sRGB, scaled by `emission_intensity`.
    pub emission: [u8; 3],
    pub emission_intensity: f32,
    /// An sRGB texture whose RGB multiplies `emission × emission_intensity`;
    /// none for plain emission. With the default black `emission` it shows
    /// nothing.
    pub emission_map: Handle<Texture>,
    /// 0 is off; otherwise pixels with alpha below this are discarded.
    pub alpha_clip: f32,
    /// UV scale and offset for every map.
    pub tiling: [f32; 2],
    pub offset: [f32; 2],
    /// Draws back faces too (leaves, cloth, flat cards).
    pub double_sided: bool,
    /// Sways in the wind: leaves, grass, palms. None stands still.
    pub wind: Option<MaterialWind>,
}

impl Default for Material {
    fn default() -> Self {
        Material {
            shader: MaterialShader::Lit,
            surface: Surface::Opaque,
            base_color: [255, 255, 255, 255],
            base_map: Handle::NONE,
            normal_map: Handle::NONE,
            metallic: 0.0,
            smoothness: 0.5,
            metallic_map: Handle::NONE,
            metallic_channels: MetallicChannels::Urp,
            occlusion_map: Handle::NONE,
            occlusion_strength: 1.0,
            emission: [0, 0, 0],
            emission_intensity: 1.0,
            emission_map: Handle::NONE,
            alpha_clip: 0.0,
            tiling: [1.0, 1.0],
            offset: [0.0, 0.0],
            double_sided: false,
            wind: None,
        }
    }
}

impl Material {
    /// The assets this material uses (its textures that are set), in field
    /// order.
    pub fn dependencies(&self) -> Vec<Guid> {
        [self.base_map, self.normal_map, self.metallic_map, self.occlusion_map, self.emission_map]
            .into_iter()
            .filter(|h| !h.is_none())
            .map(|h| h.guid)
            .collect()
    }

    /// The file as RON, ready to save.
    pub fn to_ron(&self) -> String {
        crate::to_ron(self)
    }
}

impl Asset for Material {
    const KIND: AssetKind = AssetKind::Material;
    fn load(bytes: &[u8], _: &Meta) -> Result<Self, AssetError> {
        let text = std::str::from_utf8(bytes).map_err(|e| AssetError(e.to_string()))?;
        ron::from_str(text).map_err(|e| AssetError(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(text: &str) -> Result<Material, AssetError> {
        Material::load(text.as_bytes(), &Meta::new_for("a.material.ron"))
    }

    #[test]
    fn an_empty_file_is_the_default_material() {
        let m = load("()").unwrap();
        assert_eq!(m, Material::default());
        assert_eq!((m.shader, m.surface), (MaterialShader::Lit, Surface::Opaque));
        assert_eq!(m.base_color, [255; 4]);
        assert_eq!((m.metallic, m.smoothness, m.emission_intensity), (0.0, 0.5, 1.0));
        assert_eq!((m.tiling, m.offset), ([1.0, 1.0], [0.0, 0.0]));
        assert!(m.base_map.is_none() && m.normal_map.is_none() && !m.double_sided);
        assert!(m.dependencies().is_empty());
    }

    #[test]
    fn a_material_sways_only_when_it_says_so_and_each_setting_has_a_default() {
        assert_eq!(load("()").unwrap().wind, None, "still by default");
        let m = load("(wind: Some((bend: 2.5, mask: Red, interactive: true)))").unwrap();
        let w = m.wind.expect("it sways");
        assert_eq!((w.bend, w.flutter, w.stiffness, w.height), (2.5, 1.0, 0.5, 0.0));
        assert_eq!((w.mask, w.interactive), (WindMask::Red, true));
        assert_eq!(load(&m.to_ron()).unwrap(), m, "it round-trips");
    }

    #[test]
    fn materials_round_trip_with_handles_as_guids() {
        let m = Material {
            shader: MaterialShader::Unlit,
            surface: Surface::Transparent,
            base_color: [10, 20, 30, 128],
            base_map: Handle::new(Guid(0xabc)),
            normal_map: Handle::new(Guid(0xdef)),
            metallic: 1.0,
            smoothness: 0.25,
            metallic_map: Handle::new(Guid(0x111)),
            metallic_channels: MetallicChannels::Gltf,
            occlusion_map: Handle::new(Guid(0x222)),
            occlusion_strength: 0.5,
            emission: [255, 128, 0],
            emission_intensity: 4.0,
            emission_map: Handle::new(Guid(0x333)),
            alpha_clip: 0.5,
            tiling: [2.0, 3.0],
            offset: [0.5, -0.5],
            double_sided: true,
            wind: Some(MaterialWind { flutter: 0.0, mask: WindMask::Rigid, ..Default::default() }),
        };
        let text = m.to_ron();
        assert!(text.contains("base_map: \"00000000000000000000000000000abc\""), "{text}");
        assert!(text.contains("shader: Unlit"), "{text}");
        assert!(text.contains("metallic_channels: Gltf"), "{text}");
        assert_eq!(load(&text).unwrap(), m);
        assert_eq!(
            m.dependencies(),
            [Guid(0xabc), Guid(0xdef), Guid(0x111), Guid(0x222), Guid(0x333)]
        );
        // Unset maps aren't dependencies.
        let some = Material { normal_map: Handle::NONE, occlusion_map: Handle::NONE, ..m };
        assert_eq!(some.dependencies(), [Guid(0xabc), Guid(0x111), Guid(0x333)]);
    }

    #[test]
    fn files_from_before_the_extra_maps_load_without_them() {
        let m = load(
            "(base_map: \"00000000000000000000000000000abc\", metallic: 0.5, \
             smoothness: 0.75, emission: (10, 20, 30))",
        )
        .unwrap();
        assert_eq!((m.metallic, m.smoothness, m.emission), (0.5, 0.75, [10, 20, 30]));
        assert!(m.metallic_map.is_none() && m.occlusion_map.is_none() && m.emission_map.is_none());
        assert_eq!((m.metallic_channels, m.occlusion_strength), (MetallicChannels::Urp, 1.0));
        assert_eq!(m.dependencies(), [Guid(0xabc)]);
        assert!(load("(metallic_channels: Packed)").is_err());
    }

    #[test]
    fn missing_fields_default_and_bad_files_fail() {
        let m = load("(surface: Transparent, base_color: (255, 0, 0, 64))").unwrap();
        assert_eq!(m.surface, Surface::Transparent);
        assert_eq!(m.base_color, [255, 0, 0, 64]);
        assert_eq!(m.smoothness, 0.5);
        assert!(load("(shader: Glass)").is_err());
        assert!(load("(metallic: \"lots\")").is_err());
    }
}
