//! Reign's assets: identities, import settings, typed handles, loading,
//! hot reload and packing.
//!
//! - Every asset file has a `.meta` sidecar ([`Meta`]) holding its stable
//!   [`Guid`] and its import settings ([`Importer`]). References (in scenes,
//!   in other assets) are GUIDs, wrapped in a typed [`Handle<T>`], so files
//!   can move and be renamed freely.
//! - [`AssetDb`] maps GUIDs to files and loads them as typed assets
//!   ([`Texture`], [`SpriteSheet`], [`AnimationClip`], [`Tileset`],
//!   [`Tilemap`], [`AudioClip`], [`Music`], [`Font`], [`SceneAsset`],
//!   [`ParticleEffect`], and for 3D a [`Mesh`] from a Wavefront `.obj` or
//!   a glTF 2.0 `.gltf`/`.glb`, and a [`Material`] from a
//!   `*.material.ron`). An asset made of several files (a `.gltf` and its
//!   `.bin` buffers) reads the others through a [`LoadContext`], and is
//!   reloaded when one of them changes.
//! - Development and the editor read loose files and can hot reload them
//!   ([`AssetDb::watch`] queues changes, [`AssetDb::apply_changes`] applies
//!   them at a frame boundary). Release builds read a packed archive
//!   ([`pack_dir`]) embedded in the executable.
//! - [`AssetDb::content_hash`] covers what can change the simulation, for
//!   online peers to compare.

pub mod animator;
pub mod bc7;
mod db;
mod fbx_import;
mod gltf_import;
mod guid;
mod handle;
mod image;
pub mod lighting;
pub mod material;
pub mod mesh;
mod meta;
mod pack;
pub mod particles;
pub mod prefab;
pub mod scan;
pub mod skeleton;
mod types;

use std::fmt;

pub use animator::AnimatorController;
pub use db::{AssetChange, AssetDb, AssetInfo, LoadContext};
pub use fbx_import::{KTIME_PER_SECOND, fbx_texture_files};
pub use guid::Guid;
pub use handle::Handle;
pub use image::{
    ImageError, PngError, RgbaImage, decode_image_to_rgba, decode_png, decode_png_to_rgba,
    encode_png, is_image,
};
pub use material::{Material, MaterialShader, MaterialWind, MetallicChannels, Surface, WindMask};
pub use mesh::{MaterialImages, Mesh, SubMesh};
pub use meta::{AudioSettings, Importer, META_EXT, Meta, TextureSettings};
pub use pack::{PackEntry, pack_dir, read_pack};
pub use particles::ParticleEffect;
pub use prefab::{InstantiateExt, Prefab, PrefabInstance, Prefabs, Template};
pub use reign_scene::Reflect;
pub use skeleton::{Animation, Joint, Skeleton, Transform3, blend_poses};
pub use types::{
    AnimationClip, AudioClip, ClipFrame, DataAsset, Font, Grid, LoopMode, MoveSet, Music,
    SceneAsset, Sprite, SpriteSheet, Texture, TileLayer, Tilemap, Tileset, to_ron,
};

/// The kinds of asset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AssetKind {
    Texture,
    SpriteSheet,
    AnimationClip,
    Tileset,
    Tilemap,
    AudioClip,
    Music,
    Font,
    Scene,
    Prefab,
    MoveSet,
    ParticleEffect,
    Mesh,
    Material,
    AnimatorController,
    Data,
}

impl AssetKind {
    pub const ALL: [AssetKind; 16] = [
        AssetKind::Texture,
        AssetKind::SpriteSheet,
        AssetKind::AnimationClip,
        AssetKind::Tileset,
        AssetKind::Tilemap,
        AssetKind::AudioClip,
        AssetKind::Music,
        AssetKind::Font,
        AssetKind::Scene,
        AssetKind::Prefab,
        AssetKind::MoveSet,
        AssetKind::ParticleEffect,
        AssetKind::Mesh,
        AssetKind::Material,
        AssetKind::AnimatorController,
        AssetKind::Data,
    ];

    pub fn name(self) -> &'static str {
        match self {
            AssetKind::Texture => "Texture",
            AssetKind::SpriteSheet => "SpriteSheet",
            AssetKind::AnimationClip => "AnimationClip",
            AssetKind::Tileset => "Tileset",
            AssetKind::Tilemap => "Tilemap",
            AssetKind::AudioClip => "AudioClip",
            AssetKind::Music => "Music",
            AssetKind::Font => "Font",
            AssetKind::Scene => "Scene",
            AssetKind::Prefab => "Prefab",
            AssetKind::MoveSet => "MoveSet",
            AssetKind::ParticleEffect => "ParticleEffect",
            AssetKind::Mesh => "Mesh",
            AssetKind::Material => "Material",
            AssetKind::AnimatorController => "AnimatorController",
            AssetKind::Data => "Data",
        }
    }

    /// Whether this kind can change what the simulation does: collision and
    /// level markers (tilemaps), clip timing (animation clips drive attack
    /// frames), scenes, prefabs, move sets (combat frame data) and animator
    /// controllers (which state a 3D model is in). Textures, sprite rects, sounds, fonts,
    /// meshes, materials and plain data are presentation only.
    pub fn sim_affecting(self) -> bool {
        matches!(
            self,
            AssetKind::Tilemap
                | AssetKind::AnimationClip
                | AssetKind::Scene
                | AssetKind::Prefab
                | AssetKind::MoveSet
                | AssetKind::AnimatorController
        )
    }
}

/// A type the database can load.
pub trait Asset: Send + Sync + Sized + 'static {
    const KIND: AssetKind;
    fn load(bytes: &[u8], meta: &Meta) -> Result<Self, AssetError>;

    /// Loads an asset that may read other files next to it (a `.gltf`'s
    /// `.bin` buffers) through `files`. [`AssetDb`] calls this one; the
    /// default ignores `files` and calls [`Asset::load`].
    fn load_with(bytes: &[u8], meta: &Meta, files: &LoadContext<'_>) -> Result<Self, AssetError> {
        let _ = files;
        Self::load(bytes, meta)
    }
}

/// Why an asset couldn't be read, written or loaded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetError(pub String);

impl fmt::Display for AssetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AssetError {}
