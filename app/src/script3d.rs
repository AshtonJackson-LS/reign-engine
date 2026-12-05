//! What the 3D script calls (`ctx.position3d`, `ctx.look_at3d` and the
//! rest in [`crate::CtxExt`]) do to a scene's [`Transform3D`]s.
//!
//! All of it is fixed point, so it's game state that replays exactly: the
//! turns use [`Fx::sin_deg`] and friends, never `f32`. (Drawing has its own
//! float version in [`crate::scene3d::world_matrix`].)

use reign::core::{Fx, FxVec3};
use reign::scene::{ObjectId, Scene};

use crate::scene3d::Transform3D;

/// An object's own [`Transform3D`] position, relative to its nearest
/// ancestor with one. Zero if it has none.
pub fn position(scene: &Scene, id: ObjectId) -> FxVec3 {
    scene.get::<Transform3D>(id).map_or(FxVec3::ZERO, |t| t.position)
}

/// Changes an object's [`Transform3D`], adding one if it hasn't got one.
/// Leaves the component alone when nothing changes.
fn change(scene: &mut Scene, id: ObjectId, f: impl FnOnce(&Transform3D) -> Transform3D) {
    match scene.get::<Transform3D>(id) {
        Some(t) => {
            let new = f(t);
            if new != *t
                && let Some(t) = scene.get_mut::<Transform3D>(id)
            {
                *t = new;
            }
        }
        None => {
            let new = f(&Transform3D::default());
            scene.insert(id, new);
        }
    }
}

pub fn set_position(scene: &mut Scene, id: ObjectId, at: FxVec3) {
    change(scene, id, |t| Transform3D { position: at, ..t.clone() });
}

/// An object's rotation in degrees, each in (-180, 180] once set by a
/// script. Zero if it has no [`Transform3D`].
pub fn rotation(scene: &Scene, id: ObjectId) -> FxVec3 {
    scene.get::<Transform3D>(id).map_or(FxVec3::ZERO, |t| t.rotation)
}

/// Each angle brought into (-180, 180].
pub fn wrap(degrees: FxVec3) -> FxVec3 {
    FxVec3::new(degrees.x.wrap_deg(), degrees.y.wrap_deg(), degrees.z.wrap_deg())
}

pub fn set_rotation(scene: &mut Scene, id: ObjectId, degrees: FxVec3) {
    let degrees = wrap(degrees);
    change(scene, id, |t| Transform3D { rotation: degrees, ..t.clone() });
}

/// The ancestors of `id` that have a [`Transform3D`], nearest first.
fn frames(scene: &Scene, id: ObjectId) -> Vec<&Transform3D> {
    let mut out = Vec::new();
    let mut at = scene.parent(id);
    while let Some(p) = at {
        out.extend(scene.get::<Transform3D>(p));
        at = scene.parent(p);
    }
    out
}

/// `v` times `s`, axis by axis.
fn scaled(v: FxVec3, s: FxVec3) -> FxVec3 {
    FxVec3::new(v.x * s.x, v.y * s.y, v.z * s.z)
}

/// Where an object is in 3D world space: its position carried through each
/// ancestor's [`Transform3D`] (scale, then rotation, then position).
pub fn world_position(scene: &Scene, id: ObjectId) -> FxVec3 {
    frames(scene, id)
        .into_iter()
        .fold(position(scene, id), |p, t| scaled(p, t.scale).rotated_deg(t.rotation) + t.position)
}

/// A direction in the object's own space turned into the world's: by its
/// rotation, then each ancestor's. Scale is ignored, as Unity's
/// `transform.forward` does.
pub fn world_direction(scene: &Scene, id: ObjectId, local: FxVec3) -> FxVec3 {
    let own = local.rotated_deg(rotation(scene, id));
    frames(scene, id).into_iter().fold(own, |d, t| d.rotated_deg(t.rotation))
}

/// Turns an object so its -z (the way it faces) points at `target`, a
/// world point: yaw about y, then pitch about x, no roll. Nothing happens
/// if it's already there.
pub fn look_at(scene: &mut Scene, id: ObjectId, target: FxVec3) {
    let world = target - world_position(scene, id);
    // The same direction as the object's parents see it: their turns
    // undone, outermost first (scale ignored, as in `world_direction`).
    let d = frames(scene, id).into_iter().rev().fold(world, |d, t| d.unrotated_deg(t.rotation));
    if d == FxVec3::ZERO {
        return;
    }
    let level = FxVec3::new(d.x, Fx::ZERO, d.z).length();
    // A yaw of a and pitch of b face (-sin a cos b, sin b, -cos a cos b).
    let yaw = Fx::atan2_deg(-d.x, -d.z);
    let pitch = Fx::atan2_deg(d.y, level);
    set_rotation(scene, id, FxVec3::new(pitch, yaw, Fx::ZERO));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prelude::*;
    use crate::runtime::schedule;
    use reign::behaviour::Behaviours;
    use reign::core::InputFrame;
    use reign::render::Vec3;

    /// Flies forward along its facing, turning a little every tick.
    #[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
    #[serde(default)]
    struct Flyer {
        flying: bool,
    }

    impl Behaviour<World> for Flyer {
        fn fixed_update(ctx: &mut Ctx, me: ObjectId) {
            let step = Fx::from_px(30) / TICKS_PER_SECOND;
            let ahead = ctx.forward3d(me);
            ctx.translate3d(me, ahead * step);
            ctx.rotate3d(me, FxVec3::new(Fx::ZERO, Fx::from_subpx(1, 64), Fx::ZERO));
        }
    }

    fn fly(ticks: u32) -> (FxVec3, FxVec3) {
        let mut scene = Scene::new();
        let id = scene.spawn("Plane");
        scene.insert(id, Flyer::default());
        let mut world = World::new(scene);
        let mut behaviours = Behaviours::new();
        behaviours.behaviour::<Flyer>();
        let schedule = schedule();
        for _ in 0..ticks {
            world.step(InputFrame::default(), &behaviours, &schedule);
        }
        let t = world.scene.get::<Transform3D>(id).expect("translate3d added one");
        (t.position, t.rotation)
    }

    #[test]
    fn a_script_flying_with_translate3d_lands_on_the_same_spot_every_run() {
        let (at, turned) = fly(600);
        assert_eq!(fly(600), (at, turned));
        // 600 ticks of 1.25 degrees is 750, which wraps to 30.
        assert_eq!(turned, FxVec3::from_units(0, 30, 0));
        // Pinned: a change to the maths that would change replays shows.
        assert_eq!(at, FxVec3::new(Fx::from_raw(-598), Fx::ZERO, Fx::from_raw(-1691)), "{at:?}");
        // Half a circle (radius 30 / (2 pi * 1.25 * 120 / 360) = 11.46)
        // takes it 22.9 units left, facing back the way it came.
        let (half, facing) = fly(144);
        assert_eq!(facing, FxVec3::from_units(0, 180, 0));
        // (Each step rounds to 1/256, so it drifts a little.)
        assert!(close(half, [-22.9, 0.0, 0.0], 0.6), "{half:?}");
    }

    fn close(a: FxVec3, b: [f32; 3], within: f32) -> bool {
        let a = a.to_f32();
        (0..3).all(|i| (a[i] - b[i]).abs() <= within)
    }

    type Probe = Box<dyn FnMut(&mut Ctx)>;

    thread_local! {
        static PROBE: std::cell::RefCell<Option<Probe>> = std::cell::RefCell::new(None);
    }

    /// Runs `PROBE` once in its object's `fixed_update`, to test `ctx` calls.
    #[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
    #[serde(default)]
    struct Prober {
        probing: bool,
    }

    impl Behaviour<World> for Prober {
        fn fixed_update(ctx: &mut Ctx, _: ObjectId) {
            if let Some(mut f) = PROBE.with(|p| p.borrow_mut().take()) {
                f(ctx);
            }
        }
    }

    /// A world with one object running `Prober`, and the tick that runs it.
    fn with_ctx(world: &mut World, f: impl FnMut(&mut Ctx) + 'static) {
        if world.scene.iter::<Prober>().next().is_none() {
            let id = world.scene.spawn("Prober");
            world.scene.insert(id, Prober::default());
        }
        PROBE.with(|p| *p.borrow_mut() = Some(Box::new(f)));
        let mut behaviours = Behaviours::new();
        behaviours.behaviour::<Prober>();
        world.step(InputFrame::default(), &behaviours, &schedule());
        assert!(PROBE.with(|p| p.borrow().is_none()), "the probe didn't run");
    }

    #[test]
    fn look_at3d_points_forward3d_at_the_target() {
        let mut scene = Scene::new();
        let eye = scene.spawn("Eye");
        let target = scene.spawn("Target");
        let mut world = World::new(scene);
        let spots = [(3, 4, -5), (-7, 0, 2), (0, 9, 0), (1, -6, 1), (0, 0, 8), (-12, 3, -1)];
        for (x, y, z) in spots {
            with_ctx(&mut world, move |ctx| {
                ctx.set_position3d(eye, FxVec3::from_units(1, 2, 3));
                ctx.set_position3d(target, FxVec3::from_units(x, y, z));
                let at = ctx.position3d(target);
                ctx.look_at3d(eye, at);
                let want = (at - ctx.position3d(eye)).normalize();
                let forward = ctx.forward3d(eye);
                assert!((forward - want).length() <= Fx::from_raw(4), "{forward:?} {want:?}");
                // Right and up are square to forward.
                for side in [ctx.right3d(eye), ctx.up3d(eye)] {
                    assert!(forward.dot(side).abs() <= Fx::from_raw(3), "{forward:?} {side:?}");
                }
                assert_eq!(ctx.rotation3d(eye).z, Fx::ZERO);
                let d = ctx.distance3d(eye, target).to_f32();
                let [dx, dy, dz] = (at - FxVec3::from_units(1, 2, 3)).to_f32();
                assert!((d - (dx * dx + dy * dy + dz * dz).sqrt()).abs() < 0.01);
            });
        }
        // Looking at where it already is changes nothing.
        with_ctx(&mut world, move |ctx| {
            let before = ctx.rotation3d(eye);
            ctx.look_at3d(eye, ctx.position3d(eye));
            assert_eq!(ctx.rotation3d(eye), before);
        });
    }

    #[test]
    fn rotations_wrap_into_a_half_turn_either_side() {
        let mut scene = Scene::new();
        let id = scene.spawn("Spinner");
        let mut world = World::new(scene);
        with_ctx(&mut world, move |ctx| {
            assert_eq!(ctx.rotation3d(id), FxVec3::ZERO);
            ctx.set_rotation3d(id, FxVec3::from_units(270, -190, 360));
            assert_eq!(ctx.rotation3d(id), FxVec3::from_units(-90, 170, 0));
            ctx.rotate3d(id, FxVec3::from_units(-90, 10, -180));
            assert_eq!(ctx.rotation3d(id), FxVec3::from_units(180, 180, 180));
            ctx.rotate3d(id, FxVec3::from_units(1, 0, 0));
            assert_eq!(ctx.rotation3d(id), FxVec3::from_units(-179, 180, 180));
            // Moving keeps the rotation.
            ctx.set_position3d(id, FxVec3::from_units(1, 2, 3));
            ctx.translate3d(id, FxVec3::from_units(1, 1, 1));
            assert_eq!(ctx.position3d(id), FxVec3::from_units(2, 3, 4));
            assert_eq!(ctx.rotation3d(id), FxVec3::from_units(-179, 180, 180));
        });
    }

    #[test]
    fn directions_follow_the_transform_convention() {
        let mut scene = Scene::new();
        let id = scene.spawn("Thing");
        scene.insert(
            id,
            Transform3D { rotation: FxVec3::from_units(0, 90, 0), ..Default::default() },
        );
        let mut world = World::new(scene);
        with_ctx(&mut world, move |ctx| {
            // Turned a quarter left, like the camera in scene3d's tests.
            assert_eq!(ctx.forward3d(id), FxVec3::from_units(-1, 0, 0));
            assert_eq!(ctx.right3d(id), FxVec3::from_units(0, 0, -1));
            assert_eq!(ctx.up3d(id), FxVec3::UP);
        });
    }

    #[test]
    fn children_match_the_drawn_world_matrix() {
        let mut scene = Scene::new();
        let parent = scene.spawn("Parent");
        scene.insert(
            parent,
            Transform3D {
                position: FxVec3::from_units(10, -2, 4),
                rotation: FxVec3::from_units(20, 75, -30),
                scale: FxVec3::from_units(2, 1, 3),
            },
        );
        let middle = scene.spawn_child(parent, "Middle");
        let child = scene.spawn_child(middle, "Child");
        let turn = FxVec3::from_units(-40, 10, 5);
        scene.insert(
            child,
            Transform3D {
                position: FxVec3::from_units(1, 2, -3),
                rotation: turn,
                ..Default::default()
            },
        );
        let target = scene.spawn("Target");
        scene.insert(target, Transform3D::at(FxVec3::from_units(-5, 7, 9)));

        let m = crate::scene3d::world_matrix(&scene, child);
        let drawn = m.transform_point(Vec3::ZERO);
        let fixed = world_position(&scene, child);
        assert!(close(fixed, [drawn.x, drawn.y, drawn.z], 0.05), "{fixed:?} {drawn:?}");

        // A child looking at a world point faces it in the world too.
        let aim = world_position(&scene, target);
        look_at(&mut scene, child, aim);
        let forward = world_direction(&scene, child, FxVec3::FORWARD);
        let want = (aim - world_position(&scene, child)).normalize();
        assert!((forward - want).length() <= Fx::from_raw(6), "{forward:?} {want:?}");
    }
}
