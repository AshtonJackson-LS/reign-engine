//! Tile collision and pixel-stepped movement for platformer bodies.
//!
//! Bodies sit on whole pixels and carry a subpixel remainder. Each move steps
//! one pixel at a time and stops at the first collision, so nothing tunnels
//! through thin geometry and results are exact on every machine.
//!
//! For 3D, [`precise`] has 16-bit fixed point for what one tick does to a
//! body, [`shape3d`] the shapes, their overlaps and raycasts, and [`tree3d`]
//! the quick way to the few of many shapes that could meet something.

mod aabb;
mod body;
mod platform;
pub mod precise;
pub mod shape3d;
mod tilemap;
pub mod tree3d;

pub use aabb::Aabb;
pub use body::Body;
pub use platform::MovingPlatform;
pub use tilemap::{Surface, TILE, Tile, TileMap};
