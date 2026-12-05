//! 3D meshes imported from Wavefront `.obj`, glTF 2.0 (`.gltf`, `.glb`)
//! and FBX (`.fbx`) files. All import as the same [`Mesh`] asset
//! ([`crate::AssetKind::Mesh`]), so whatever draws one draws the others;
//! [`Mesh::load`](crate::Asset::load) tells them apart by their bytes (glTF
//! is JSON or starts with `glTF`, binary FBX starts with `Kaydara FBX
//! Binary`, ASCII FBX with a `; FBX` comment), and a file named `.fbx` is
//! always read as FBX.
//!
//! # The model's own materials
//!
//! A model brings its materials along, as Unity imports a model's
//! materials: [`Mesh::materials`] holds them as ordinary [`Material`]s,
//! and each [`SubMesh::material_index`] says which one it is drawn with
//! (`None`: the model doesn't say; use a default or a material asset).
//! [`Mesh::submesh_material`] does that lookup.
//!
//! A material's textures come in two kinds:
//!
//! - A texture that is a file next to the model (`textures/wood.png` or
//!   `.jpg`) is
//!   an asset of its own, so the material's `base_map` (or `normal_map`,
//!   `metallic_map`, `occlusion_map`, `emission_map`) is an ordinary
//!   [`Handle<Texture>`](crate::Texture), loaded and hot reloaded like any
//!   other.
//! - A texture inside the model (a `.glb`'s binary chunk, or a `data:`
//!   URI) has no asset, so it is decoded into [`Mesh::images`] and the
//!   material's handle stays [`Handle::NONE`]; [`Mesh::material_images`]
//!   (one per material) holds its index there.
//!
//! [`Mesh::base_image`], [`Mesh::normal_image`], [`Mesh::metallic_image`],
//! [`Mesh::occlusion_image`] and [`Mesh::emission_image`] give a
//! material's embedded images. A map is never both: an embedded image means a nil
//! handle. PNG and JPEG images are decoded (any colour type, made RGBA8,
//! told apart by their bytes); other formats, and textures that can't be
//! found, are skipped with a warning and leave the map empty, so a model
//! always loads.
//!
//! # OBJ
//!
//! The importer reads `v`, `vt`, `vn` and `f` lines; `usemtl` starts a new
//! [`SubMesh`]; `o`, `g`, `s`, comments and anything else are ignored.
//! Faces may use any of the forms `v`, `v/vt`, `v//vn` and `v/vt/vn`, with
//! 1-based or negative (counted back from the latest) indices; polygons
//! with more than three corners are split into a fan of triangles. Corners
//! with the same position, UV and normal become one vertex.
//!
//! The winding is kept as written: OBJ faces are counter-clockwise from
//! the front, as the renderer expects. UVs are flipped vertically (`1 - v`)
//! because textures are stored top row first. Missing UVs are `[0, 0]`;
//! missing normals are made smooth from the faces around each position,
//! weighted by their area.
//!
//! Loaded through the database, the `.mtl` files named by `mtllib` lines
//! are read too (relative to the `.obj`; a missing one is a warning), and
//! every material they define (`newmtl`) goes into [`Mesh::materials`] in
//! file order: `Kd` is the base colour (taken as sRGB, as most tools write
//! it), `d` (or `1 - Tr`) its alpha, transparent below 1; `Ke` the
//! emission; `Pm` metallic; `Pr` roughness, else `Ns` (0 to 1000) as
//! smoothness `sqrt(Ns / 1000)`; `map_Kd` the base map, `norm`,
//! `map_Bump` or `bump` the normal map, `map_Ke` the emission map
//! (multiplying `Ke`, so it needs a `Ke` to show) and `map_Pm` the metallic
//! map (greyscale, read as [`MetallicChannels::Urp`]: red is metallic, an
//! opaque alpha keeps the smoothness); files are relative to the `.mtl`,
//! looked up as texture assets, and options such as `-bm 1` are skipped.
//! `map_Pr` (a separate roughness map) has no slot and is ignored. A
//! `usemtl` name with no such material has no `material_index`.
//! [`Mesh::from_obj`] alone reads no `.mtl`.
//!
//! # glTF
//!
//! The default scene (else the first, else every node that isn't a child)
//! is walked through its node tree, and every mesh a node uses is baked in
//! with the node's world transform (matrix or translation/rotation/scale):
//! positions by the transform, normals by its inverse transpose and
//! renormalised. A mirroring transform (negative determinant) flips the
//! triangles' winding so they stay counter-clockwise from the front. glTF
//! is right-handed, +Y up and in metres, like the renderer, so nothing else
//! is converted.
//!
//! Each primitive becomes one [`SubMesh`] named after its material (the
//! material's name, `"material N"` for an unnamed one, `""` for none);
//! consecutive primitives with the same material share one. Triangle lists,
//! strips and fans are imported; points and lines are skipped with a
//! warning. Primitives without indices use their vertices in order. UVs
//! come from `TEXCOORD_0` unflipped (glTF's origin is already the top-left);
//! missing UVs are `[0, 0]` and missing normals are made smooth as for OBJ.
//! Morph targets, cameras and lights are ignored; skins and their
//! animations are imported (see [Skinning](#skinning)). Vertices aren't
//! shared between primitives.
//!
//! Every glTF material becomes one entry of [`Mesh::materials`], in file
//! order (so `material_index` is the glTF material index), mapped from the
//! metallic-roughness model:
//!
//! | glTF | [`Material`] |
//! | --- | --- |
//! | `baseColorFactor` (linear) | `base_color`, made sRGB; alpha kept |
//! | `baseColorTexture` | `base_map`, or an embedded image |
//! | `normalTexture` | `normal_map`, or an embedded image |
//! | `metallicFactor` | `metallic` |
//! | `roughnessFactor` | `smoothness` = 1 - roughness |
//! | `metallicRoughnessTexture` | `metallic_map` (or an embedded image), `metallic_channels` = `Gltf` |
//! | `occlusionTexture` / its `strength` | `occlusion_map` (or an embedded image) / `occlusion_strength` |
//! | `emissiveFactor` (linear) | `emission`, made sRGB |
//! | `emissiveTexture` | `emission_map`, or an embedded image |
//! | `KHR_materials_emissive_strength` | `emission_intensity` (else 1) |
//! | `alphaMode` `BLEND` / `MASK` | `Surface::Transparent` / `alpha_clip` = `alphaCutoff` |
//! | `doubleSided` | `double_sided` |
//! | `KHR_texture_transform` `scale` / `offset` of the base colour texture | `tiling` / `offset` |
//! | `KHR_materials_unlit` | `MaterialShader::Unlit` (else `Lit`) |
//!
//! With `metallic_channels` = `Gltf` the factors stay multipliers of the
//! texture, as glTF says: metallic is `metallic × B` and roughness
//! `(1 - smoothness) × G`, which is `roughnessFactor × G` (see
//! [`crate::material`]). An emissive texture with no `emissiveFactor` shows
//! nothing, as the spec says (the factor defaults to black). An occlusion
//! texture packed with metallic-roughness (the same image, ORM) is used
//! for both, read from its red and its blue and green channels.
//!
//! The normal map's `scale`, texture rotation, `KHR_texture_transform` on
//! maps other than the base colour (`tiling` and `offset` are shared),
//! samplers and UV sets other than the first aren't used (the renderer's
//! material has no slot for them).
//!
//! # Skinning
//!
//! A glTF model whose meshes are bound to a skin imports as Unity imports
//! a rigged model: [`Mesh::skeleton`] holds its joints, [`Mesh::joints`]
//! and [`Mesh::weights`] bind every vertex to up to four of them, and
//! [`Mesh::animations`] holds the clips that move them (see
//! [`crate::skeleton`] for the types, conventions and posing).
//!
//! - The skeleton is the first skin used by a mesh in the scene (lowest
//!   skin index); a model with several skins warns, and meshes bound to
//!   the others import as unskinned meshes.
//! - Its joints are the skin's joints plus any nodes between them and
//!   their common root, so every joint's parent is a joint; parents come
//!   before children (in the file's child order). The root is the lowest
//!   common ancestor if it is a joint, else that ancestor's children on
//!   the way to the joints, and [`Skeleton::root_transform`] is the world
//!   transform of the node above them. A joint not in the skin gets the
//!   inverse of its rest world matrix as its inverse bind, a skin without
//!   `inverseBindMatrices` identity ones.
//! - A skinned primitive (on a node with that skin, with `JOINTS_0` and
//!   `WEIGHTS_0`) keeps its vertices in bind space: its node's transform
//!   isn't baked in, as glTF says, since the joints place it. `JOINTS_0`
//!   is renumbered from skin slots to skeleton joints; weights are made to
//!   sum to 1 (a slot naming a joint the skin doesn't have loses its
//!   weight); unused slots, and every slot of a vertex with no weight
//!   (which is then bound fully), point at joint 0. Only the first four
//!   influences are read (`JOINTS_1` warns).
//! - When the model has a skeleton, every other primitive is bound
//!   rigidly (weight 1) so that `joints` covers every vertex: to the
//!   nearest joint at or above its node, else to an extra root joint
//!   named `"(static)"` that no animation moves. Its vertices are placed so
//!   that the rest pose leaves them where their node puts them (baked as
//!   without a skin, then through the inverse of the joint's rest skin
//!   matrix), so they follow that joint when it moves.
//! - Animation channels that target the skeleton's joints become
//!   [`Animation`]s (unnamed ones are `"Animation N"`, N the glTF index;
//!   `duration` is the last key time). Channels on other nodes and morph
//!   target weights are skipped with a warning, as is a channel whose keys
//!   are unreadable or out of order; an animation left with no channel is
//!   skipped. A model without a skin imports no animations.
//!
//! A model without a skin, and every OBJ, has an empty `joints` and
//! `weights`, no skeleton and no animations; its vertices are baked as
//! above.
//!
//! # FBX
//!
//! Binary FBX 7.x (32- and 64-bit offsets, zlib-compressed arrays) and
//! ASCII FBX 7.x are read; FBX 6 and older are refused. Like Unity's import:
//!
//! - Every `Mesh` geometry of every model is baked in with the model's
//!   world transform: `Lcl Translation`/`Rotation`/`Scaling`, rotation and
//!   scaling pivots and offsets, pre- and post-rotation, `RotationOrder`,
//!   and the geometric transform. Polygons become fans of triangles (wound
//!   as written: counter-clockwise from the front); normals and UVs (layer
//!   0) may be per corner, per control point or per polygon, direct or
//!   indexed; missing normals are made smooth per control point. UVs are
//!   flipped vertically (`1 - v`).
//! - The axes and units are converted (`GlobalSettings`' `UpAxis`,
//!   `FrontAxis`, `CoordAxis` with their signs, and `UnitScaleFactor` in
//!   centimetres), so a Z-up file in centimetres comes in Y up in metres.
//! - Every `Material` becomes one of [`Mesh::materials`], in file order;
//!   each material a model uses (by `LayerElementMaterial`) gives one
//!   [`SubMesh`] over the whole file, named after it. `DiffuseColor` ×
//!   `DiffuseFactor` is the base colour (taken as sRGB; white when a
//!   diffuse texture is set), `Opacity` (else `1 - TransparencyFactor`) its
//!   alpha and transparent below 1, `EmissiveColor`/`EmissiveFactor` the
//!   emission and its intensity, `Shininess` (0 to 100) the smoothness
//!   `sqrt(s / 100)`, Maya's `roughness`/`metallic` when there. Textures on
//!   `DiffuseColor`, `NormalMap`/`Bump` and `EmissiveColor` become the
//!   base, normal and emission maps (with a texture's `Scaling` and
//!   `Translation` as the base map's tiling and offset): a texture asset at
//!   its relative path, else by file name next to the FBX, in its
//!   `<name>.fbm` folder or in `textures/`; else the image embedded in its
//!   `Video`.
//! - Skin clusters bind vertices to up to four bones (the strongest,
//!   weights made to sum to 1), with inverse binds from the clusters'
//!   `Transform` and `TransformLink`. Models moved by an animation are
//!   joints too, so an animated prop without a skin imports as a rigid
//!   skeleton; the skeleton is built as for glTF (common root, a
//!   `"(static)"` joint for meshes outside it).
//! - Each `AnimationStack` (its first layer) becomes an [`Animation`]
//!   named after it, from `LocalStart` to `LocalStop`: its curves
//!   (constant, linear or cubic keys) are sampled 30 times a second and at
//!   every key, and each moved joint gets translation, rotation and scale
//!   channels.
//! - Blend shapes, NURBS and other non-mesh geometry, cameras and lights
//!   are skipped with a warning.
//!
//! Buffers and images can be the `.glb` binary chunk, base64 `data:` URIs,
//! or files next to the glTF (a path relative to it, like `ship.bin`).
//! Those files are assets of their own (plain [`crate::AssetKind::Data`],
//! or [`crate::AssetKind::Texture`] for a `.png`, `.jpg` or `.jpeg`), so they are packed with
//! it and found the same way loose and packed; changing a buffer reloads
//! the meshes that read it, and a texture appearing, disappearing or
//! being renamed reloads the meshes that refer to it by path.

use std::borrow::Cow;
use std::collections::BTreeMap;

use crate::{
    Animation, Asset, AssetError, AssetKind, Handle, LoadContext, Material, Meta, MetallicChannels,
    RgbaImage, Skeleton, Surface, Texture,
};

/// A triangle mesh: one entry per vertex in `positions`, `normals` and
/// `uvs` (always the same length), and three `indices` per triangle, plus
/// the model's own materials (see the [module docs](self)).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mesh {
    pub positions: Vec<[f32; 3]>,
    /// Unit length.
    pub normals: Vec<[f32; 3]>,
    /// Texture coordinates with v going down the texture (0 is the top row).
    pub uvs: Vec<[f32; 2]>,
    /// Triangles, counter-clockwise from the front.
    pub indices: Vec<u32>,
    /// Ranges of `indices` drawn with one material each, in file order.
    pub submeshes: Vec<SubMesh>,
    /// The model's own materials, indexed by [`SubMesh::material_index`]:
    /// a glTF file's, or those of an OBJ file's `.mtl` libraries. Their
    /// texture handles point at texture assets next to the model; textures
    /// inside it are in [`Mesh::images`] instead.
    pub materials: Vec<Material>,
    /// One per entry of [`Mesh::materials`]: which of [`Mesh::images`] its
    /// maps use, for textures embedded in the model.
    pub material_images: Vec<MaterialImages>,
    /// Images embedded in the model (a `.glb`'s chunk or `data:` URIs),
    /// decoded to RGBA8, top row first, each once however many materials
    /// use it. Base colour and emission images are sRGB; normal, metallic
    /// and occlusion maps linear, as for texture assets.
    pub images: Vec<RgbaImage>,
    /// Up to four joints per vertex, indices into the
    /// [`skeleton`](Mesh::skeleton)'s joints: empty for a mesh that isn't
    /// skinned, else one per vertex (see the [module docs](self#skinning)).
    pub joints: Vec<[u16; 4]>,
    /// The weights of [`Mesh::joints`], one per vertex when skinned, each
    /// summing to 1 (a vertex with no weight is bound fully to its first
    /// joint).
    pub weights: Vec<[f32; 4]>,
    /// The joints a skinned glTF model is bound to; `None` for a model
    /// without a skin.
    pub skeleton: Option<Skeleton>,
    /// The model's animation clips that move its skeleton (glTF only).
    pub animations: Vec<Animation>,
}

/// Which of a [`Mesh`]'s embedded [`images`](Mesh::images) a material's
/// maps use: indices into [`Mesh::images`], `None` for a map that is a
/// texture asset (the material's handle) or not set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct MaterialImages {
    pub base_map: Option<usize>,
    pub normal_map: Option<usize>,
    /// Laid out as the material's `metallic_channels` says (glTF's blue
    /// metallic, green roughness, for an imported glTF).
    pub metallic_map: Option<usize>,
    pub occlusion_map: Option<usize>,
    pub emission_map: Option<usize>,
}

/// A run of a [`Mesh`]'s indices that share one material.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct SubMesh {
    /// The OBJ `usemtl` name (`""` for faces before any), or the glTF
    /// material's name (`"material N"` if it has none, `""` for no material).
    pub material: String,
    /// The first index in [`Mesh::indices`].
    pub start: u32,
    /// How many indices (three per triangle).
    pub count: u32,
    /// The model's own material for it, in [`Mesh::materials`]; `None` if
    /// the model has none for it (a glTF primitive without a material, an
    /// OBJ `usemtl` name no `.mtl` defines).
    pub material_index: Option<usize>,
}

impl Mesh {
    /// Parses the text of a Wavefront `.obj` file. Errors name the line.
    /// No `.mtl` file is read, so the mesh has no materials; loading it
    /// through the asset database reads them.
    pub fn from_obj(text: &str) -> Result<Mesh, AssetError> {
        let mut parser = ObjParser::default();
        for (i, line) in text.lines().enumerate() {
            parser.line(line).map_err(|e| AssetError(format!("line {}: {e}", i + 1)))?;
        }
        Ok(parser.finish().mesh)
    }

    /// Parses a glTF 2.0 file: a `.gltf` (JSON) or a `.glb` (binary).
    /// `read_file` reads an external buffer by its path relative to the
    /// glTF file (`ship.bin`, `../shared/ship.bin`); it is only called for
    /// buffers that aren't in the `.glb` or a `data:` URI. Textures that
    /// are files of their own need the asset database (load the mesh
    /// through it); here they are skipped with a warning.
    pub fn from_gltf(
        bytes: &[u8],
        read_file: impl FnMut(&str) -> Result<Cow<'static, [u8]>, AssetError>,
    ) -> Result<Mesh, AssetError> {
        crate::gltf_import::import(bytes, &mut ReadOnly(read_file))
    }

    /// Parses an FBX file, binary or ASCII (version 7 and later). Textures
    /// that are files of their own need the asset database (load the mesh
    /// through it); here only images embedded in the file are used.
    pub fn from_fbx(bytes: &[u8]) -> Result<Mesh, AssetError> {
        crate::fbx_import::import(
            bytes,
            &mut ReadOnly(|path: &str| {
                Err(AssetError(format!("can't read {path} without the asset database")))
            }),
        )
    }

    /// How many triangles the mesh has.
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    /// Whether the mesh is bound to a skeleton (it has one, and skinning
    /// data for every vertex).
    pub fn is_skinned(&self) -> bool {
        self.skeleton.is_some() && !self.joints.is_empty()
    }

    /// The positions moved by `skin_matrices` (from
    /// [`Skeleton::skin_matrices`]): each vertex by the weighted blend of
    /// its joints' matrices. A mesh that isn't skinned, and joints with no
    /// matrix, leave positions where they are.
    pub fn skinned_positions(&self, skin_matrices: &[[[f32; 4]; 4]]) -> Vec<[f32; 3]> {
        if self.joints.len() != self.positions.len() || self.weights.len() != self.positions.len() {
            return self.positions.clone();
        }
        self.positions
            .iter()
            .zip(self.joints.iter().zip(&self.weights))
            .map(|(&p, (joints, weights))| {
                let mut out = [0.0; 3];
                for (&joint, &weight) in joints.iter().zip(weights) {
                    if weight == 0.0 {
                        continue;
                    }
                    let moved = skin_matrices
                        .get(usize::from(joint))
                        .map_or(p, |m| crate::skeleton::mat_point(m, p));
                    for (o, m) in out.iter_mut().zip(moved) {
                        *o += weight * m;
                    }
                }
                out
            })
            .collect()
    }

    /// The model's own material for `submesh`, if it has one.
    pub fn submesh_material(&self, submesh: &SubMesh) -> Option<&Material> {
        self.materials.get(submesh.material_index?)
    }

    /// The embedded base colour image of [`Mesh::materials`]`[material]`,
    /// if it has one (else its `base_map` handle, if set, is the texture).
    pub fn base_image(&self, material: usize) -> Option<&RgbaImage> {
        self.images.get(self.material_images.get(material)?.base_map?)
    }

    /// The embedded normal map of [`Mesh::materials`]`[material]`, if it
    /// has one (else its `normal_map` handle, if set, is the texture).
    pub fn normal_image(&self, material: usize) -> Option<&RgbaImage> {
        self.images.get(self.material_images.get(material)?.normal_map?)
    }

    /// The embedded metallic map of [`Mesh::materials`]`[material]`, if it
    /// has one (else its `metallic_map` handle, if set, is the texture).
    pub fn metallic_image(&self, material: usize) -> Option<&RgbaImage> {
        self.images.get(self.material_images.get(material)?.metallic_map?)
    }

    /// The embedded occlusion map of [`Mesh::materials`]`[material]`, if it
    /// has one (else its `occlusion_map` handle, if set, is the texture).
    pub fn occlusion_image(&self, material: usize) -> Option<&RgbaImage> {
        self.images.get(self.material_images.get(material)?.occlusion_map?)
    }

    /// The embedded emission map of [`Mesh::materials`]`[material]`, if it
    /// has one (else its `emission_map` handle, if set, is the texture).
    pub fn emission_image(&self, material: usize) -> Option<&RgbaImage> {
        self.images.get(self.material_images.get(material)?.emission_map?)
    }
}

impl Asset for Mesh {
    const KIND: AssetKind = AssetKind::Mesh;
    /// Without a database, glTF files can only use embedded buffers and
    /// images, and OBJ files get no `.mtl` materials.
    fn load(bytes: &[u8], _: &Meta) -> Result<Self, AssetError> {
        Mesh::from_bytes(
            bytes,
            &mut ReadOnly(|path: &str| {
                Err(AssetError(format!("can't read {path} without the asset database")))
            }),
        )
    }

    fn load_with(bytes: &[u8], _: &Meta, files: &LoadContext<'_>) -> Result<Self, AssetError> {
        Mesh::from_bytes(bytes, &mut &*files)
    }
}

impl Mesh {
    fn from_bytes(bytes: &[u8], files: &mut dyn Files) -> Result<Mesh, AssetError> {
        let fbx_name = files.model_path().is_some_and(|p| p.to_ascii_lowercase().ends_with(".fbx"));
        if fbx_name || crate::fbx_import::is_fbx(bytes) {
            return crate::fbx_import::import(bytes, files);
        }
        if crate::gltf_import::is_gltf(bytes) {
            return crate::gltf_import::import(bytes, files);
        }
        let text = std::str::from_utf8(bytes).map_err(|e| AssetError(e.to_string()))?;
        let mut parser = ObjParser::default();
        for (i, line) in text.lines().enumerate() {
            parser.line(line).map_err(|e| AssetError(format!("line {}: {e}", i + 1)))?;
        }
        let libraries = std::mem::take(&mut parser.libraries);
        let mut mesh = parser.finish();
        for library in libraries {
            match files.read(&library) {
                Ok(bytes) => read_mtl(&library, &String::from_utf8_lossy(&bytes), files, &mut mesh),
                Err(e) => log::warn!("OBJ: skipping the material library {library}: {e}"),
            }
        }
        for submesh in &mut mesh.mesh.submeshes {
            submesh.material_index = mesh_material_named(&mesh.material_names, &submesh.material);
        }
        Ok(mesh.mesh)
    }
}

/// What an importer can reach besides the file's own bytes, by paths
/// relative to that file.
pub(crate) trait Files {
    /// The bytes of another file (a glTF buffer, an OBJ's `.mtl`).
    fn read(&mut self, path: &str) -> Result<Cow<'static, [u8]>, AssetError>;
    /// The texture asset that is the file at `path`.
    fn texture(&mut self, path: &str) -> Result<Handle<Texture>, AssetError>;
    /// The asset path of the model being loaded, if known (an FBX file
    /// looks for textures in its `<name>.fbm` folder).
    fn model_path(&self) -> Option<String> {
        None
    }
}

impl Files for &LoadContext<'_> {
    fn read(&mut self, path: &str) -> Result<Cow<'static, [u8]>, AssetError> {
        LoadContext::read(self, path)
    }
    fn texture(&mut self, path: &str) -> Result<Handle<Texture>, AssetError> {
        self.handle(path)
    }
    fn model_path(&self) -> Option<String> {
        Some(self.path().to_owned())
    }
}

/// Files read by a closure, without the database to look textures up in.
struct ReadOnly<F>(F);

impl<F: FnMut(&str) -> Result<Cow<'static, [u8]>, AssetError>> Files for ReadOnly<F> {
    fn read(&mut self, path: &str) -> Result<Cow<'static, [u8]>, AssetError> {
        (self.0)(path)
    }
    fn texture(&mut self, path: &str) -> Result<Handle<Texture>, AssetError> {
        Err(AssetError(format!("can't look up the texture {path} without the asset database")))
    }
}

/// An OBJ mesh being given the materials of its `.mtl` libraries.
struct ObjMesh {
    mesh: Mesh,
    /// The `newmtl` name of each of `mesh.materials`.
    material_names: Vec<String>,
}

/// The index of the last material called `name` (a later library's
/// definition wins, as in most importers).
fn mesh_material_named(names: &[String], name: &str) -> Option<usize> {
    names.iter().rposition(|n| n == name)
}

/// Adds the materials of the `.mtl` file at `library` (relative to the
/// `.obj`) to `out`.
fn read_mtl(library: &str, text: &str, files: &mut dyn Files, out: &mut ObjMesh) {
    let folder = library.rsplit_once(['/', '\\']).map_or("", |(dir, _)| dir);
    let mut current: Option<Material> = None;
    // Whether the current material has `Pr`, which wins over `Ns`.
    let mut roughness = false;
    let finish = |out: &mut ObjMesh, material: Option<Material>| {
        if let Some(m) = material {
            out.mesh.materials.push(m);
            out.mesh.material_images.push(MaterialImages::default());
        }
    };
    for (i, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("");
        let mut words = line.split_whitespace();
        let Some(keyword) = words.next() else { continue };
        let args: Vec<&str> = words.collect();
        if keyword == "newmtl" {
            finish(out, current.take());
            out.material_names.push(args.join(" "));
            current = Some(Material::default());
            roughness = false;
            continue;
        }
        let Some(m) = current.as_mut() else { continue };
        let warn = |e: String| log::warn!("{library} line {}: {e}", i + 1);
        let floats = || args.iter().map(|a| number(a)).collect::<Result<Vec<f32>, String>>();
        let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        match keyword {
            "Kd" | "Ke" => match floats() {
                Ok(v) if v.len() >= 3 => {
                    let rgb = [byte(v[0]), byte(v[1]), byte(v[2])];
                    if keyword == "Kd" {
                        m.base_color = [rgb[0], rgb[1], rgb[2], m.base_color[3]];
                    } else {
                        m.emission = rgb;
                    }
                }
                Ok(_) => warn(format!("{keyword} needs r, g and b")),
                Err(e) => warn(e),
            },
            "d" | "Tr" | "Pm" | "Pr" | "Ns" => match floats().map(|v| v.first().copied()) {
                Ok(Some(v)) => match keyword {
                    "d" | "Tr" => {
                        let alpha = if keyword == "d" { v } else { 1.0 - v };
                        m.base_color[3] = byte(alpha);
                        m.surface = if m.base_color[3] < 255 {
                            Surface::Transparent
                        } else {
                            Surface::Opaque
                        };
                    }
                    "Pm" => m.metallic = v.clamp(0.0, 1.0),
                    "Pr" => {
                        m.smoothness = 1.0 - v.clamp(0.0, 1.0);
                        roughness = true;
                    }
                    _ if !roughness => m.smoothness = (v / 1000.0).clamp(0.0, 1.0).sqrt(),
                    _ => {}
                },
                Ok(None) => warn(format!("{keyword} needs a value")),
                Err(e) => warn(e),
            },
            "map_Kd" | "norm" | "map_Bump" | "map_bump" | "bump" | "map_Ke" | "map_Pm" => {
                let Some(file) = map_file(&args) else {
                    warn(format!("{keyword} needs a file"));
                    continue;
                };
                let path = if folder.is_empty() { file } else { format!("{folder}/{file}") };
                match files.texture(&path) {
                    Ok(handle) => match keyword {
                        "map_Kd" => m.base_map = handle,
                        "map_Ke" => m.emission_map = handle,
                        // A greyscale metallic map: red is metallic, and
                        // its alpha (opaque) leaves smoothness as it is.
                        "map_Pm" => {
                            m.metallic_map = handle;
                            m.metallic_channels = MetallicChannels::Urp;
                        }
                        _ => m.normal_map = handle,
                    },
                    Err(e) => warn(format!("skipping {keyword}: {e}")),
                }
            }
            _ => {}
        }
    }
    finish(out, current);
}

/// The file name of an `.mtl` map line's arguments, after any options
/// (`-bm 0.5`, `-o 0 0 0`, `-clamp on`, `-imfchan r`...).
fn map_file(args: &[&str]) -> Option<String> {
    let mut i = 0;
    while i < args.len() && args[i].starts_with('-') {
        let option = args[i];
        i += 1;
        if matches!(option, "-imfchan" | "-type") {
            i += 1;
            continue;
        }
        while i < args.len() && (args[i].parse::<f32>().is_ok() || matches!(args[i], "on" | "off"))
        {
            i += 1;
        }
    }
    let file = args.get(i..)?.join(" ");
    (!file.is_empty()).then_some(file)
}

/// Smooth unit normals for `positions` from the `triangles` (three indices
/// each) around each one, weighted by their area, as for OBJ files without
/// normals. Positions on no triangle point straight up.
pub(crate) fn smooth_normals(positions: &[[f32; 3]], triangles: &[u32]) -> Vec<[f32; 3]> {
    let mut sums = vec![[0.0; 3]; positions.len()];
    for t in triangles.as_chunks::<3>().0 {
        let [a, b, c] = t.map(|i| positions[i as usize]);
        // The cross product's length is twice the triangle's area.
        let n = cross(sub(b, a), sub(c, a));
        let mut seen = [u32::MAX; 3];
        for (k, &i) in t.iter().enumerate() {
            if !seen.contains(&i) {
                seen[k] = i;
                sums[i as usize] = add(sums[i as usize], n);
            }
        }
    }
    sums.into_iter().map(normalize).collect()
}

/// A face corner: indices into the file's positions, UVs and normals.
type Corner = (u32, Option<u32>, Option<u32>);

#[derive(Default)]
struct ObjParser {
    positions: Vec<[f32; 3]>,
    uvs: Vec<[f32; 2]>,
    normals: Vec<[f32; 3]>,
    vertices: BTreeMap<Corner, u32>,
    /// The file corner each output vertex came from.
    corners: Vec<Corner>,
    indices: Vec<u32>,
    submeshes: Vec<SubMesh>,
    /// Per file position: the sum of the normals of the faces around it,
    /// each as long as twice the face's area.
    smooth: Vec<[f32; 3]>,
    /// The `.mtl` files named by `mtllib` lines.
    libraries: Vec<String>,
}

impl ObjParser {
    fn line(&mut self, line: &str) -> Result<(), String> {
        let line = line.split('#').next().unwrap_or("");
        let mut words = line.split_whitespace();
        let Some(keyword) = words.next() else { return Ok(()) };
        let args: Vec<&str> = words.collect();
        match keyword {
            "v" => {
                let [x, y, z] = numbers::<3>(&args, "a position needs x, y and z")?;
                self.positions.push([x, y, z]);
            }
            "vt" => {
                let u = number(args.first().ok_or("a texture coordinate needs u")?)?;
                let v = args.get(1).map_or(Ok(0.0), |a| number(a))?;
                self.uvs.push([u, 1.0 - v]);
            }
            "vn" => {
                let n = numbers::<3>(&args, "a normal needs x, y and z")?;
                self.normals.push(n);
            }
            "f" => self.face(&args)?,
            "usemtl" => self.use_material(args.join(" ")),
            "mtllib" => self.libraries.extend(mtl_names(&args.join(" "))),
            _ => {}
        }
        Ok(())
    }

    fn face(&mut self, args: &[&str]) -> Result<(), String> {
        if args.len() < 3 {
            return Err(format!("a face needs at least 3 corners, not {}", args.len()));
        }
        let corners = args.iter().map(|a| self.corner(a)).collect::<Result<Vec<_>, _>>()?;
        self.add_face_normal(&corners);
        let vertices: Vec<u32> = corners.into_iter().map(|c| self.vertex(c)).collect();
        if self.submeshes.is_empty() {
            self.submeshes.push(SubMesh::default());
        }
        for i in 1..vertices.len() - 1 {
            self.indices.extend([vertices[0], vertices[i], vertices[i + 1]]);
        }
        let start = self.submeshes.last().expect("pushed").start;
        self.submeshes.last_mut().expect("pushed").count = self.indices.len() as u32 - start;
        Ok(())
    }

    fn corner(&self, text: &str) -> Result<Corner, String> {
        let parts: Vec<&str> = text.split('/').collect();
        if parts.len() > 3 {
            return Err(format!("`{text}` is not a face corner (v, v/vt, v//vn or v/vt/vn)"));
        }
        let v = index(parts[0], self.positions.len(), "position", text)?
            .ok_or_else(|| format!("`{text}` has no position index"))?;
        let vt = match parts.get(1) {
            Some(p) => index(p, self.uvs.len(), "texture coordinate", text)?,
            None => None,
        };
        let vn = match parts.get(2) {
            Some(p) => index(p, self.normals.len(), "normal", text)?,
            None => None,
        };
        Ok((v, vt, vn))
    }

    /// Adds the polygon's area-weighted normal to each of its positions.
    fn add_face_normal(&mut self, corners: &[Corner]) {
        let p = |i: usize| self.positions[corners[i].0 as usize];
        let mut n = [0.0; 3];
        for i in 1..corners.len() - 1 {
            // The cross product's length is twice the triangle's area.
            n = add(n, cross(sub(p(i), p(0)), sub(p(i + 1), p(0))));
        }
        self.smooth.resize(self.positions.len(), [0.0; 3]);
        let mut seen = Vec::with_capacity(corners.len());
        for c in corners {
            if !seen.contains(&c.0) {
                seen.push(c.0);
                self.smooth[c.0 as usize] = add(self.smooth[c.0 as usize], n);
            }
        }
    }

    fn vertex(&mut self, corner: Corner) -> u32 {
        let next = self.corners.len() as u32;
        *self.vertices.entry(corner).or_insert_with(|| {
            self.corners.push(corner);
            next
        })
    }

    fn use_material(&mut self, name: String) {
        match self.submeshes.last_mut() {
            Some(last) if last.material == name => {}
            Some(last) if last.count == 0 => last.material = name,
            _ => self.submeshes.push(SubMesh {
                material: name,
                start: self.indices.len() as u32,
                count: 0,
                material_index: None,
            }),
        }
    }

    fn finish(self) -> ObjMesh {
        let mut mesh = Mesh {
            positions: Vec::with_capacity(self.corners.len()),
            normals: Vec::with_capacity(self.corners.len()),
            uvs: Vec::with_capacity(self.corners.len()),
            indices: self.indices,
            submeshes: self.submeshes.into_iter().filter(|s| s.count > 0).collect(),
            ..Mesh::default()
        };
        for &(v, vt, vn) in &self.corners {
            mesh.positions.push(self.positions[v as usize]);
            mesh.uvs.push(vt.map_or([0.0, 0.0], |t| self.uvs[t as usize]));
            let n = match vn {
                Some(n) => self.normals[n as usize],
                // Smooth, from the faces around the position.
                None => self.smooth[v as usize],
            };
            mesh.normals.push(normalize(n));
        }
        ObjMesh { mesh, material_names: Vec::new() }
    }
}

/// The file names in an `mtllib` line: several may be listed, and a name
/// may have spaces in it, so the line is split after each `.mtl`.
fn mtl_names(line: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = line.trim();
    while !rest.is_empty() {
        let lower = rest.to_ascii_lowercase();
        let end = lower
            .match_indices(".mtl")
            .map(|(i, _)| i + 4)
            .find(|&e| rest[e..].is_empty() || rest[e..].starts_with(char::is_whitespace))
            .unwrap_or(rest.len());
        names.push(rest[..end].to_owned());
        rest = rest[end..].trim_start();
    }
    names
}

/// A corner's index (1-based, or negative counting back from the last of
/// `count` so far) as a 0-based one. Empty is none.
fn index(text: &str, count: usize, what: &str, corner: &str) -> Result<Option<u32>, String> {
    if text.is_empty() {
        return Ok(None);
    }
    let i: i64 = text.parse().map_err(|_| format!("`{text}` in `{corner}` is not an index"))?;
    let resolved = match i {
        0 => None,
        i if i > 0 => Some(i - 1),
        i => Some(count as i64 + i),
    };
    match resolved {
        Some(r) if (0..count as i64).contains(&r) => Ok(Some(r as u32)),
        _ => Err(format!("{what} index {i} in `{corner}` is out of range (there are {count})")),
    }
}

fn number(text: &str) -> Result<f32, String> {
    match text.parse::<f32>() {
        Ok(n) if n.is_finite() => Ok(n),
        _ => Err(format!("`{text}` is not a number")),
    }
}

fn numbers<const N: usize>(args: &[&str], missing: &str) -> Result<[f32; N], String> {
    if args.len() < N {
        return Err(missing.to_owned());
    }
    let mut out = [0.0; N];
    for (o, a) in out.iter_mut().zip(args) {
        *o = number(a)?;
    }
    Ok(out)
}

pub(crate) fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub(crate) fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub(crate) fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// `n` at unit length; straight up if it has none.
pub(crate) fn normalize(n: [f32; 3]) -> [f32; 3] {
    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if len > 1e-12 { [n[0] / len, n[1] / len, n[2] / len] } else { [0.0, 1.0, 0.0] }
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUAD: &str = "\
# a unit quad facing +z
mtllib quad.mtl
o Quad
v 0 0 0
v 1 0 0
v 1 1 0
v 0 1 0
vt 0 0
vt 1 0
vt 1 1
vt 0 1
vn 0 0 1
s off
f 1/1/1 2/2/1 3/3/1
f 1/1/1 3/3/1 4/4/1
";

    const CUBE: &str = "\
v -1 -1 -1
v  1 -1 -1
v  1  1 -1
v -1  1 -1
v -1 -1  1
v  1 -1  1
v  1  1  1
v -1  1  1
f 1 4 3 2
f 5 6 7 8
f 1 2 6 5
f 2 3 7 6
f 3 4 8 7
f 4 1 5 8
";

    fn close(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5)
    }

    #[test]
    fn a_quad_with_uvs_and_normals_shares_its_vertices() {
        let mesh = Mesh::from_obj(QUAD).unwrap();
        assert_eq!(mesh.positions.len(), 4);
        assert_eq!((mesh.normals.len(), mesh.uvs.len()), (4, 4));
        assert_eq!(mesh.indices, [0, 1, 2, 0, 2, 3]);
        assert_eq!(mesh.triangle_count(), 2);
        assert!(mesh.normals.iter().all(|&n| n == [0.0, 0.0, 1.0]));
        // V is flipped: the file's bottom-left (0, 0) is the texture's
        // bottom row, v = 1.
        assert_eq!(mesh.uvs, [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]]);
        assert_eq!(
            mesh.submeshes,
            [SubMesh { material: String::new(), start: 0, count: 6, material_index: None }]
        );
    }

    #[test]
    fn a_cube_without_normals_gets_smooth_ones() {
        let mesh = Mesh::from_obj(CUBE).unwrap();
        assert_eq!(mesh.positions.len(), 8);
        assert_eq!(mesh.triangle_count(), 12);
        assert!(mesh.uvs.iter().all(|&uv| uv == [0.0, 0.0]));
        for (p, n) in mesh.positions.iter().zip(&mesh.normals) {
            // Every corner's smooth normal points straight out of the cube.
            let s = 1.0 / 3f32.sqrt();
            assert!(close(*n, [p[0] * s, p[1] * s, p[2] * s]), "{p:?} -> {n:?}");
        }
        // The winding is kept: the first face's triangle faces -z.
        let [a, b, c] = [0, 1, 2].map(|i| mesh.positions[mesh.indices[i] as usize]);
        assert!(cross(sub(b, a), sub(c, a))[2] < 0.0);
    }

    #[test]
    fn usemtl_starts_submeshes() {
        let text = "\
v 0 0 0
v 1 0 0
v 1 1 0
v 0 1 0
f 1 2 3
usemtl Red
f 1 2 3
f 1 3 4
usemtl Blue
usemtl Green
f 1 3 4
usemtl Green
f 1 2 4
usemtl Unused
";
        let mesh = Mesh::from_obj(text).unwrap();
        let sub = |m: &str, start, count| SubMesh {
            material: m.into(),
            start,
            count,
            material_index: None,
        };
        assert_eq!(mesh.submeshes, [sub("", 0, 3), sub("Red", 3, 6), sub("Green", 9, 6)]);
        assert_eq!(mesh.indices.len(), 15);
    }

    #[test]
    fn negative_indices_count_back_from_the_latest() {
        let text = "\
v 0 0 0
v 9 9 9
v 1 0 0
v 0 1 0
vt 0.5 0.25
vn 0 0 -1
f -3/-1/-1 -2/-1/-1 -1/-1/-1
";
        let mesh = Mesh::from_obj(text).unwrap();
        assert_eq!(mesh.positions, [[9.0, 9.0, 9.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
        assert!(mesh.uvs.iter().all(|&uv| uv == [0.5, 0.75]));
        assert!(mesh.normals.iter().all(|&n| n == [0.0, 0.0, -1.0]));
    }

    #[test]
    fn polygons_become_fans_and_corner_forms_mix() {
        let text = "\
v 0 0 0
v 1 0 0
v 2 1 0
v 1 2 0
v 0 1 0
vt 0 0
vn 0 0 1
f 1//1 2//1 3//1 4//1 5//1
f 1/1 2/1 3/1
";
        let mesh = Mesh::from_obj(text).unwrap();
        assert_eq!(&mesh.indices[..9], [0, 1, 2, 0, 2, 3, 0, 3, 4]);
        assert_eq!(mesh.triangle_count(), 4);
        // `1//1` and `1/1` are different vertices: one has a normal, the
        // other a UV.
        assert_eq!(mesh.positions.len(), 8);
        assert!(mesh.normals.iter().all(|&n| close(n, [0.0, 0.0, 1.0])));
    }

    #[test]
    fn mtl_file_names_and_map_options_are_parsed() {
        assert_eq!(mtl_names("a.mtl"), ["a.mtl"]);
        assert_eq!(mtl_names("my crate.mtl  b.MTL"), ["my crate.mtl", "b.MTL"]);
        assert_eq!(mtl_names("odd.mtlx"), ["odd.mtlx"]);
        let file = |line: &str| map_file(&line.split_whitespace().collect::<Vec<_>>());
        assert_eq!(file("wood.png").as_deref(), Some("wood.png"));
        assert_eq!(file("-bm 0.5 -s 1 1 1 -clamp on my wood.png").as_deref(), Some("my wood.png"));
        assert_eq!(file("-imfchan r bump.png").as_deref(), Some("bump.png"));
        assert_eq!(file("-bm 2"), None);
    }

    #[test]
    fn bad_files_say_which_line() {
        let err = |t: &str| Mesh::from_obj(t).unwrap_err().0;
        assert_eq!(err("v 0 0 0\nv 1 x 0\n"), "line 2: `x` is not a number");
        let e = err("v 0 0 0\nv 1 0 0\nv 0 1 0\n\nf 1 2 4\n");
        assert!(e.starts_with("line 5: position index 4"), "{e}");
        assert!(err("v 0 0 0\nf 1 1\n").starts_with("line 2: a face needs at least 3"));
        assert!(err("v 0 0 0\nf 0 1 1\n").starts_with("line 2: position index 0"));
        assert!(err("v 0 0 0\nf -2 1 1\n").starts_with("line 2: position index -2"));
        assert!(err("v 0 0 0\nf 1/1 1 1\n").starts_with("line 2: texture coordinate index 1"));
        assert!(err("v 0 0\n").starts_with("line 1: a position needs"));
        assert!(err("v 0 0 0\nf 1/a/ 1 1\n").starts_with("line 2: `a` in `1/a/`"));
    }
}
