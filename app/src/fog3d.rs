//! 3D fog: the [`FogVolume3D`] component (boxes of drifting fog lit by the
//! sun through its shadows, like HDRP's Local Volumetric Fog) and the
//! [`Environment3D`]'s height fog and volumetric settings, turned into what
//! the renderer draws. Drawing only: the game never sees the fog, so none
//! of it is in rollback, and the maths here is in floats on purpose.
//!
//! [`Environment3D`]: crate::Environment3D

use reign::core::{Fx, FxVec3};
use reign::render::{Environment, FogVolume, HeightFog, Vec3, VolumetricFog};
use reign::scene::{Component, Reflect, Rgba8, Scene};
use serde::{Deserialize, Serialize};

use crate::scene3d::{Environment3D, color, world_matrix};

/// How finely an [`Environment3D`]'s volumetric fog is worked out.
///
/// [`Environment3D`]: crate::Environment3D
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Reflect)]
pub enum VolumetricQuality {
    /// A quarter of the screen's resolution, 24 steps along each ray.
    Low,
    /// Half the resolution, 32 steps.
    #[default]
    Medium,
    /// Half the resolution, 48 steps: finer light shafts.
    High,
}

impl VolumetricQuality {
    fn render(self) -> reign::render::VolumetricQuality {
        match self {
            VolumetricQuality::Low => reign::render::VolumetricQuality::Low,
            VolumetricQuality::Medium => reign::render::VolumetricQuality::Medium,
            VolumetricQuality::High => reign::render::VolumetricQuality::High,
        }
    }
}

/// A box of fog at the object, like HDRP's Local Volumetric Fog: lit by the
/// [`DirectionalLight`] (or the moon, with a [`DayNightCycle`]) through
/// its shadows, so light falls through it in shafts between trees and
/// pillars, and by nearby [`Light3D`]s. Its wisps drift with the scene's
/// [`WindZone`]s and roll in gusts; with `reactive`, moving bodies (a
/// [`Rigidbody3D`] with a collider, or a [`FoliageBender`]) part it and
/// leave a swirling wake. The object's `Transform3D` turns and scales the
/// box. Only drawn: the game never sees it.
///
/// [`DirectionalLight`]: crate::DirectionalLight
/// [`DayNightCycle`]: crate::DayNightCycle
/// [`Light3D`]: crate::Light3D
/// [`WindZone`]: crate::WindZone
/// [`Rigidbody3D`]: crate::Rigidbody3D
/// [`FoliageBender`]: crate::FoliageBender
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct FogVolume3D {
    /// The box, in units, centred on the object.
    pub size: FxVec3,
    /// How thick it is, per unit: 0.1 is a light mist, 1 a wall of fog.
    #[reflect(range(0, 4))]
    pub density: Fx,
    /// Its colour in light.
    pub color: Rgba8,
    /// About how wide its wisps are, in units.
    #[reflect(range(0, 100))]
    pub noise_scale: Fx,
    /// How patchy it is: 0 even, 1 wisps and gaps.
    #[reflect(range(0, 1))]
    pub noise_strength: Fx,
    /// How fast its wisps drift on their own, in units a second.
    pub drift: FxVec3,
    /// How fast they drift with the wind, times its strength.
    #[reflect(range(0, 10))]
    pub speed: Fx,
    /// How far in from its sides it fades in, in units.
    #[reflect(range(0, 50))]
    pub edge_fade: Fx,
    /// Moving bodies part it and swirl it as they pass.
    pub reactive: bool,
}

impl Default for FogVolume3D {
    fn default() -> Self {
        FogVolume3D {
            size: FxVec3::from_units(10, 3, 10),
            density: Fx::from_subpx(0, 64),
            color: Rgba8::rgb(235, 238, 245),
            noise_scale: Fx::from_px(3),
            noise_strength: Fx::from_subpx(0, 160),
            drift: FxVec3::ZERO,
            speed: Fx::from_subpx(0, 128),
            edge_fade: Fx::ONE,
            reactive: true,
        }
    }
}

/// An [`Environment3D`]'s height fog as the renderer takes it: its own
/// height and falloff, with the fog's colour and density. `None` when off.
pub fn height_fog(e: &Environment3D) -> Option<HeightFog> {
    e.height_fog.then(|| HeightFog {
        color: color(e.fog_color),
        density: e.fog_density.to_f32().max(0.0),
        height: e.fog_height.to_f32(),
        falloff: e.fog_falloff.to_f32().max(0.0),
        anisotropy: e.fog_anisotropy.to_f32(),
    })
}

/// Height fog takes on a [`crate::DayNightCycle`]'s haze as the distance
/// fog does: call round `daynight::apply`. Before, lends the distance fog
/// the height fog's colour if it has none (so the cycle tints it); after,
/// gives the height fog whatever colour that came out as.
pub struct DayTint {
    lent: bool,
}

impl DayTint {
    pub fn before(environment: &mut Option<Environment>) -> DayTint {
        let Some(env) = environment.as_mut() else { return DayTint { lent: false } };
        let (Some(h), None) = (env.height_fog, env.fog) else {
            return DayTint { lent: false };
        };
        env.fog = Some(reign::render::DistanceFog {
            color: h.color,
            mode: reign::render::FogMode::Exponential { density: 0.0 },
        });
        DayTint { lent: true }
    }

    pub fn after(self, environment: &mut Option<Environment>) {
        let Some(env) = environment.as_mut() else { return };
        if let (Some(h), Some(f)) = (env.height_fog.as_mut(), env.fog) {
            h.color = f.color;
        }
        if self.lent {
            env.fog = None;
        }
    }
}

fn vec3(v: FxVec3) -> Vec3 {
    let [x, y, z] = v.to_f32();
    Vec3::new(x, y, z)
}

/// Whether any of the scene's fog volumes part round moving bodies: then
/// the benders are gathered even without interactive foliage.
pub fn stirred(scene: &Scene) -> bool {
    scene.iter::<FogVolume3D>().any(|(_, f)| f.reactive && f.density > Fx::ZERO)
}

/// The scene's volumetric fog for a frame: its [`FogVolume3D`]s, and the
/// first [`Environment3D`]'s height fog marched near the camera when it
/// has `volumetric_fog`. `None` when there's nothing to march, which costs
/// nothing.
pub fn volumetric(scene: &Scene) -> Option<VolumetricFog> {
    let env = scene.iter::<Environment3D>().next().map(|(_, e)| e);
    let volumes: Vec<FogVolume> = scene
        .iter::<FogVolume3D>()
        .filter(|(_, f)| f.density > Fx::ZERO)
        .map(|(id, f)| FogVolume {
            transform: world_matrix(scene, id),
            size: vec3(f.size),
            density: f.density.to_f32(),
            color: color(f.color),
            noise_scale: f.noise_scale.to_f32().max(0.01),
            noise_strength: f.noise_strength.to_f32().clamp(0.0, 1.0),
            drift: vec3(f.drift),
            wind_speed: f.speed.to_f32(),
            edge_fade: f.edge_fade.to_f32().max(0.0),
            reactive: f.reactive,
        })
        .collect();
    let height = env.is_some_and(|e| e.volumetric_fog && e.height_fog);
    let defaults = Environment3D::default();
    let e = env.unwrap_or(&defaults);
    let fog = VolumetricFog {
        quality: e.volumetric_quality.render(),
        anisotropy: e.fog_anisotropy.to_f32(),
        distance: e.volumetric_distance.to_f32().max(0.0),
        height_fog: height,
        volumes,
    };
    fog.is_active().then_some(fog)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene3d::Transform3D;

    #[test]
    fn fog_is_off_by_default() {
        let e = Environment3D::default();
        assert!(!e.height_fog && !e.volumetric_fog);
        assert_eq!(height_fog(&e), None);
        let mut scene = Scene::new();
        let id = scene.spawn("Environment");
        scene.insert(id, e.clone());
        assert_eq!(volumetric(&scene), None, "nothing to march");
        assert_eq!(crate::scene3d::scene_environment(&scene).unwrap().height_fog, None);
        // Volumetric on with height fog off marches nothing either.
        scene.insert(id, Environment3D { volumetric_fog: true, ..e });
        assert_eq!(volumetric(&scene), None);
    }

    #[test]
    fn height_fog_takes_the_fogs_colour_and_density() {
        let e = Environment3D {
            height_fog: true,
            fog_height: Fx::from_px(2),
            fog_density: Fx::from_subpx(0, 64),
            fog_color: Rgba8::rgb(200, 100, 50),
            ..Environment3D::default()
        };
        let h = height_fog(&e).unwrap();
        assert_eq!((h.height, h.density), (2.0, 0.25));
        assert_eq!(h.color, color(Rgba8::rgb(200, 100, 50)));
        assert!(h.falloff > 0.0 && h.anisotropy > 0.0);
    }

    #[test]
    fn volumes_are_placed_by_their_object_and_height_fog_marched_when_asked() {
        let mut scene = Scene::new();
        let id = scene.spawn("Fog");
        scene.insert(id, Transform3D::at(FxVec3::from_units(1, 2, 3)));
        scene.insert(id, FogVolume3D::default());
        let fog = volumetric(&scene).unwrap();
        assert_eq!(fog.volumes.len(), 1);
        assert!(!fog.height_fog, "no environment: volumes only");
        let at = fog.volumes[0].transform.transform_point(Vec3::ZERO);
        assert!((at - Vec3::new(1.0, 2.0, 3.0)).length() < 1e-4);
        assert!(stirred(&scene));
        let env = scene.spawn("Environment");
        let e = Environment3D { height_fog: true, volumetric_fog: true, ..Default::default() };
        scene.insert(env, e);
        assert!(volumetric(&scene).unwrap().height_fog);
        // A volume of no density isn't drawn.
        scene.insert(id, FogVolume3D { density: Fx::ZERO, ..FogVolume3D::default() });
        assert_eq!(volumetric(&scene).unwrap().volumes.len(), 0);
        assert!(!stirred(&scene));
    }

    #[test]
    fn a_day_night_cycle_tints_height_fog_with_or_without_distance_fog() {
        let h = HeightFog::default();
        let mut env = Some(Environment { height_fog: Some(h), ..Environment::default() });
        let tint = DayTint::before(&mut env);
        assert!(env.unwrap().fog.is_some(), "lent while the cycle runs");
        // What the cycle does: colour the distance fog.
        env.as_mut().unwrap().fog.as_mut().unwrap().color = reign::render::Color::rgb8(9, 8, 7);
        tint.after(&mut env);
        let env = env.unwrap();
        assert_eq!(env.fog, None, "and given back");
        assert_eq!(env.height_fog.unwrap().color, reign::render::Color::rgb8(9, 8, 7));
    }
}
