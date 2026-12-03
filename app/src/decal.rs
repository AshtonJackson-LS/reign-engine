//! Decals in scenes: the [`Decal3D`] component (like URP's Decal
//! Projector), its lifetime on the tick, and what the renderer draws for
//! it ([`reign::render::Decal`]; see `reign_render::decals` for how).
//!
//! A decal is drawing only, but it's a component like any other, so
//! spawning one is spawning an object; a decal with a `lifetime` counts
//! its age in ticks (game state, so it replays exactly) and its object is
//! despawned when it runs out.

use reign::assets::{Handle, Material, Texture};
use reign::core::{Fx, FxVec3};
use reign::render::{Color, Mat4, Vec3};
use reign::scene::{Component, ObjectId, Rgba8, Scene};
use serde::{Deserialize, Serialize};

/// Projects a material (or an image) onto the meshes inside a box, like
/// URP's Decal Projector: bullet holes, blood, cracks, puddles, graffiti,
/// road markings, footprints. It projects along the object's -z (the way
/// a [`Camera3D`](crate::Camera3D) looks), the image's top along its +y.
/// Only opaque meshes get it, never transparent ones or the ocean. Only
/// drawn: the game never sees it, except for its `age`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct Decal3D {
    /// A `.material.ron`: its base map and colour, normal map,
    /// smoothness, metallic and emission (tiling and offset too). Empty
    /// uses `texture`.
    pub material: Handle<Material>,
    /// An image to project when there's no material; empty is a soft dark
    /// splat.
    pub texture: Handle<Texture>,
    /// Multiplies the material's or image's colour and alpha.
    pub color: Rgba8,
    /// The box it projects through, in units: the image's width (x) and
    /// height (y), and how deep it reaches (z), centred on the object. The
    /// object's scale scales it too.
    pub size: FxVec3,
    /// 0 is invisible, 1 as the image is.
    #[reflect(range(0, 1))]
    pub opacity: Fx,
    /// Surfaces turned this many degrees from facing it (or more) get none
    /// of it; it fades out over the last 30%. Keeps it from stretching
    /// down the sides of things.
    #[reflect(range(1, 180))]
    pub fade_angle: Fx,
    /// Not drawn further than this from the camera, in units, fading out
    /// over the last tenth; 0 is any distance.
    #[reflect(range(0, 1000))]
    pub draw_distance: Fx,
    /// Where decals overlap, a higher one is drawn over a lower one.
    pub sort_order: i32,
    /// Ticks until it's despawned with its object (120 a second); 0 lasts
    /// for ever.
    pub lifetime: u32,
    /// Ticks it fades out over at the end of its lifetime.
    pub fade_out: u32,
    /// Ticks it has lived: counted while the game plays.
    pub age: u32,
}

impl Default for Decal3D {
    fn default() -> Self {
        Decal3D {
            material: Handle::NONE,
            texture: Handle::NONE,
            color: Rgba8::WHITE,
            size: FxVec3::from_units(1, 1, 1),
            opacity: Fx::ONE,
            fade_angle: Fx::from_px(70),
            draw_distance: Fx::ZERO,
            sort_order: 0,
            lifetime: 0,
            fade_out: 0,
            age: 0,
        }
    }
}

impl Decal3D {
    /// How much of it is left for its age: 1 until its last `fade_out`
    /// ticks, then down to 0 at the end of its lifetime.
    pub fn life_left(&self) -> f32 {
        if self.lifetime == 0 || self.fade_out == 0 {
            return 1.0;
        }
        let left = self.lifetime.saturating_sub(self.age);
        (left as f32 / self.fade_out.min(self.lifetime) as f32).min(1.0)
    }
}

/// Ages every [`Decal3D`] with a lifetime by a tick and despawns those
/// whose time is up. Returns the despawned objects.
pub fn tick(scene: &mut Scene) -> Vec<ObjectId> {
    let ids: Vec<ObjectId> =
        scene.iter::<Decal3D>().filter(|(_, d)| d.lifetime > 0).map(|(id, _)| id).collect();
    let mut done = Vec::new();
    for id in ids {
        if let Some(d) = scene.get_mut::<Decal3D>(id) {
            d.age = d.age.saturating_add(1);
            if d.age >= d.lifetime {
                done.push(id);
            }
        }
    }
    for &id in &done {
        scene.despawn(id);
    }
    done
}

/// The decals' tick, as a system: after everything has moved.
pub(crate) fn system(ctx: &mut crate::Ctx) -> reign::behaviour::Flow {
    if ctx.game.scene.iter::<Decal3D>().next().is_some() {
        tick(ctx.scene_mut());
    }
    reign::behaviour::Flow::Continue
}

/// What [`ctx.spawn_decal3d`](crate::CtxExt::spawn_decal3d) makes: an
/// object called "Decal" at `at` facing into a surface whose normal is
/// `normal`, `size` across and half that deep, projecting `material` or
/// `texture`, despawned after `lifetime` ticks (0: never) and fading out
/// over its last quarter (at most two seconds).
pub fn spawn(
    scene: &mut Scene,
    material: Handle<Material>,
    texture: Handle<Texture>,
    at: FxVec3,
    normal: FxVec3,
    size: Fx,
    lifetime: u32,
) -> ObjectId {
    let id = scene.spawn("Decal");
    scene.insert(id, crate::scene3d::Transform3D::at(at));
    // Looking into the surface, against its normal.
    if normal != FxVec3::ZERO {
        crate::script3d::look_at(scene, id, at - normal);
    }
    let decal = Decal3D {
        material,
        texture,
        size: FxVec3::new(size, size, size / 2),
        lifetime,
        fade_out: (lifetime / 4).min(2 * crate::TICKS_PER_SECOND as u32),
        ..Default::default()
    };
    scene.insert(id, decal);
    id
}

/// The renderer's decal for one, to draw with a material (set its
/// `material`): its box placed by the object, sized, tinted and faded for
/// its age.
pub fn render_decal(scene: &Scene, id: ObjectId, d: &Decal3D) -> reign::render::Decal {
    let size = d.size.to_f32();
    let model =
        crate::scene3d::world_matrix(scene, id) * Mat4::scale(Vec3::new(size[0], size[1], size[2]));
    reign::render::Decal {
        model,
        tint: Color::rgba8(d.color.r, d.color.g, d.color.b, d.color.a),
        opacity: d.opacity.to_f32().clamp(0.0, 1.0) * d.life_left(),
        fade_angle: d.fade_angle.to_f32(),
        draw_distance: d.draw_distance.to_f32().max(0.0),
        sort_order: d.sort_order,
        ..Default::default()
    }
}

/// The image a decal with neither material nor texture projects: a soft
/// dark splat with ragged edges, fading out from the middle.
pub fn splat_image() -> (Vec<u8>, u32) {
    const SIDE: u32 = 128;
    let mut rgba = Vec::with_capacity((SIDE * SIDE * 4) as usize);
    for y in 0..SIDE {
        for x in 0..SIDE {
            let d = |v: u32| (v as f32 + 0.5) / SIDE as f32 * 2.0 - 1.0;
            let (u, v) = (d(x), d(y));
            let angle = v.atan2(u);
            // Lobes round the edge, so it isn't a perfect circle.
            let edge = 0.72 + 0.1 * (angle * 5.0).sin() + 0.06 * (angle * 11.0 + 1.3).sin();
            let r = (u * u + v * v).sqrt() / edge;
            let a = (1.0 - r).clamp(0.0, 1.0).powf(0.6);
            rgba.extend([28, 24, 22, (a * 235.0) as u8]);
        }
    }
    (rgba, SIDE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_decal_fades_out_and_despawns_at_the_end_of_its_lifetime() {
        let mut scene = Scene::new();
        let at = FxVec3::from_units(1, 0, 2);
        let id = spawn(
            &mut scene,
            Handle::NONE,
            Handle::NONE,
            at,
            FxVec3::from_units(0, 1, 0),
            Fx::ONE,
            8,
        );
        let forever = scene.spawn("Mark");
        scene.insert(forever, Decal3D::default());
        let d = scene.get::<Decal3D>(id).unwrap().clone();
        assert_eq!((d.fade_out, d.size.z), (2, Fx::from_subpx(0, 128)));
        assert_eq!(d.life_left(), 1.0);
        let mut ages = Vec::new();
        for _ in 0..7 {
            assert!(tick(&mut scene).is_empty());
            ages.push(scene.get::<Decal3D>(id).unwrap().life_left());
        }
        assert_eq!(ages, vec![1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.5]);
        assert_eq!(tick(&mut scene), vec![id]);
        assert!(!scene.contains(id));
        assert!(scene.contains(forever), "no lifetime, no end");
        assert_eq!(scene.get::<Decal3D>(forever).unwrap().age, 0);
    }

    #[test]
    fn a_spawned_decal_looks_into_the_surface() {
        let mut scene = Scene::new();
        let at = FxVec3::from_units(0, 0, -3);
        // A wall facing +z: the decal looks along -z, its +y up.
        let id = spawn(
            &mut scene,
            Handle::NONE,
            Handle::NONE,
            at,
            FxVec3::from_units(0, 0, 1),
            Fx::ONE,
            0,
        );
        let m = crate::scene3d::world_matrix(&scene, id);
        let ahead = m.transform_vector(Vec3::new(0.0, 0.0, -1.0));
        assert!((ahead - Vec3::new(0.0, 0.0, -1.0)).length() < 1e-3, "{ahead:?}");
        // On the floor: looking straight down.
        let id = spawn(
            &mut scene,
            Handle::NONE,
            Handle::NONE,
            at,
            FxVec3::from_units(0, 1, 0),
            Fx::ONE,
            0,
        );
        let m = crate::scene3d::world_matrix(&scene, id);
        let ahead = m.transform_vector(Vec3::new(0.0, 0.0, -1.0));
        assert!((ahead - Vec3::new(0.0, -1.0, 0.0)).length() < 1e-2, "{ahead:?}");
        let decal = render_decal(&scene, id, scene.get::<Decal3D>(id).unwrap());
        assert_eq!(decal.opacity, 1.0);
    }
}
