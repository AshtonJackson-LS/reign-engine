//! The [`Clouds`] component: procedural clouds in the 3D sky that drift
//! with the scene's wind and shade the ground. Drawing only.

use reign::core::Fx;
use reign::render::{Environment, Vec3, Wind};
use reign::scene::{Component, Rgba8, Scene};
use serde::{Deserialize, Serialize};

/// A layer of clouds over the 3D world, like HDRP's Volumetric Clouds:
/// drawn in the [`Environment3D`]'s sky (so it needs one with `draw_sky`)
/// and lit by the [`DirectionalLight`]: white with silver linings at noon,
/// golden underneath at sunset, moonlit at night with a [`DayNightCycle`].
/// `volumetric` clouds have depth, filling the layer from `height` up to
/// `height + thickness`, and hide behind mountains; without it they're a
/// cheaper flat layer at `height`. Reflection probes and the ocean see a
/// flat version of the same clouds. They drift with the scene's
/// directional [`WindZone`]s (a gentle breeze along +x without any) and
/// throw soft shadows on everything that receives shadows. Only drawn: the
/// game never sees them. The first one counts.
///
/// [`Environment3D`]: crate::Environment3D
/// [`DirectionalLight`]: crate::DirectionalLight
/// [`DayNightCycle`]: crate::DayNightCycle
/// [`WindZone`]: crate::WindZone
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct Clouds {
    /// How much of the sky they cover: 0 none, 1 overcast.
    #[reflect(range(0, 1))]
    pub coverage: Fx,
    /// How solid they look, 0..1.
    #[reflect(range(0, 1))]
    pub density: Fx,
    /// How high the layer is, in units above y = 0.
    #[reflect(range(1, 5000))]
    pub height: Fx,
    /// About how wide a cloud is, in units.
    #[reflect(range(1, 5000))]
    pub scale: Fx,
    /// How fast they drift, times the wind's strength, in units a second.
    #[reflect(range(0, 100))]
    pub speed: Fx,
    /// Tints them.
    pub color: Rgba8,
    /// How dark their shadows on the ground are: 0 none, 1 no sunlight.
    #[reflect(range(0, 1))]
    pub shadows: Fx,
    /// Clouds with depth, raymarched through the layer; off for a cheaper
    /// flat layer.
    pub volumetric: bool,
    /// How deep the layer is, in units, when volumetric.
    #[reflect(range(1, 5000))]
    pub thickness: Fx,
    /// What kind of clouds, when volumetric: 0 flat stratus sheets, 100
    /// tall heaped cumulus.
    #[reflect(range(0, 100))]
    pub cloud_type: u8,
}

impl Default for Clouds {
    fn default() -> Self {
        Clouds {
            coverage: Fx::from_subpx(0, 128),
            density: Fx::from_subpx(0, 230),
            height: Fx::from_px(120),
            scale: Fx::from_px(90),
            speed: Fx::from_px(3),
            color: Rgba8::rgb(255, 255, 255),
            shadows: Fx::from_subpx(0, 153),
            volumetric: true,
            thickness: Fx::from_px(80),
            cloud_type: 70,
        }
    }
}

/// Which way, and how hard, clouds are pushed: the sum of the directional
/// wind zones across the ground, or a gentle breeze along +x without any.
pub fn drift(wind: &Wind) -> [f32; 2] {
    let mut sum = Vec3::ZERO;
    let mut any = false;
    for z in wind.zones.iter().filter(|z| !z.spherical) {
        any = true;
        sum = sum + z.direction.normalize() * z.main;
    }
    if any { [sum.x, sum.z] } else { [1.0, 0.0] }
}

/// Puts the scene's first [`Clouds`] in `environment`'s sky, drifted as
/// far as `wind` takes them in `seconds`. Without clouds, or with none
/// covering the sky, it's left as it was.
pub fn apply(scene: &Scene, environment: &mut Option<Environment>, wind: &Wind, seconds: f32) {
    let Some((_, c)) = scene.iter::<Clouds>().next() else { return };
    let Some(env) = environment.as_mut() else { return };
    if c.coverage <= Fx::ZERO || c.density <= Fx::ZERO {
        return;
    }
    let [x, z] = drift(wind);
    let speed = c.speed.to_f32();
    env.clouds = Some(reign::render::Clouds {
        coverage: c.coverage.to_f32(),
        density: c.density.to_f32(),
        height: c.height.to_f32(),
        scale: c.scale.to_f32().max(1.0),
        // Moving with the wind is the layer moving against the noise.
        offset: [-x * speed * seconds, -z * speed * seconds],
        time: seconds,
        color: crate::scene3d::color(c.color),
        shadows: c.shadows.to_f32(),
        thickness: c.thickness.to_f32().max(1.0),
        cloud_type: f32::from(c.cloud_type.min(100)) / 100.0,
        volumetric: c.volumetric,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use reign::render::WindSource;

    #[test]
    fn clouds_drift_with_directional_wind_only() {
        assert_eq!(drift(&Wind::default()), [1.0, 0.0]);
        let zone = |spherical, direction, main| WindSource {
            spherical,
            direction,
            main,
            ..WindSource::default()
        };
        let wind = Wind {
            zones: vec![
                zone(false, Vec3::new(0.0, 0.0, 2.0), 3.0),
                zone(true, Vec3::new(1.0, 0.0, 0.0), 9.0),
            ],
            ..Wind::default()
        };
        let [x, z] = drift(&wind);
        assert!(x.abs() < 1e-6 && (z - 3.0).abs() < 1e-6, "{x} {z}");
    }

    #[test]
    fn no_coverage_leaves_the_sky_alone() {
        let mut scene = Scene::new();
        let id = scene.spawn("Clouds");
        scene.insert(id, Clouds { coverage: Fx::ZERO, ..Clouds::default() });
        let mut env = Some(Environment::default());
        apply(&scene, &mut env, &Wind::default(), 3.0);
        assert_eq!(env, Some(Environment::default()));
        scene.insert(id, Clouds::default());
        apply(&scene, &mut env, &Wind::default(), 2.0);
        let c = env.unwrap().clouds.unwrap();
        assert_eq!(c.offset, [-6.0, -0.0]);
        assert_eq!(c.coverage, 0.5);
    }
}
