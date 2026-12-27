//! Sound in 3D, like Unity's AudioSource spatial blend and AudioListener:
//! the [`AudioSource3D`] and [`AudioListener3D`] components, how loud and
//! how far left or right a sound at a point is heard ([`spatialize`]), and
//! [`Loops`], which keeps looping sources playing as things move.
//!
//! The components are game state (fixed point, replayed exactly). What
//! they sound like is presentation: worked out in floats from the scene
//! as it is drawn, never read back by the simulation. A one-shot leaves a
//! tick as an [`Event::Sound3D`](crate::runtime::Event::Sound3D) carrying
//! where it happened; a looping source plays while its object is active
//! and `playing` is set, and [`Loops`] follows it each tick.

use std::collections::{BTreeMap, BTreeSet};

use reign::assets::{AudioClip, Guid, Handle};
use reign::audio::VoiceId;
use reign::core::{Fx, FxVec3};
use reign::render::{Mat4, Vec3};
use reign::scene::{Component, ObjectId, Reflect, Scene};
use serde::{Deserialize, Serialize};

use crate::runtime::{Ctx, CtxExt, TICKS_PER_SECOND, World};
use crate::scene3d::{scene_camera, world_matrix};

/// How a 3D sound fades with distance, as in Unity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Reflect)]
pub enum Rolloff {
    /// Full volume out to `min_distance`, then `min_distance / distance`:
    /// half as loud twice as far. It stops getting quieter at
    /// `max_distance`.
    #[default]
    Logarithmic,
    /// Full volume out to `min_distance`, falling in a straight line to
    /// silence at `max_distance`.
    Linear,
}

/// How a sound at a point is heard: what an [`AudioSource3D`] or
/// `ctx.play_sound3d` sends with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Spatial3D {
    /// Percent: 0 plays it flat (2D, full volume, centred), 100 fully by
    /// where it is.
    pub blend: u8,
    pub min_distance: Fx,
    pub max_distance: Fx,
    pub rolloff: Rolloff,
}

impl Default for Spatial3D {
    fn default() -> Self {
        Spatial3D {
            blend: 100,
            min_distance: Fx::ONE,
            max_distance: Fx::from_px(500),
            rolloff: Rolloff::Logarithmic,
        }
    }
}

/// Where 3D sound is heard from: put it on the camera or the player. The
/// lowest-id active one counts; without one, sound is heard from the
/// camera 3D is drawn through (the highest-priority [`Camera3D`]).
///
/// [`Camera3D`]: crate::scene3d::Camera3D
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct AudioListener3D {}

/// A sound at the object's [`Transform3D`](crate::scene3d::Transform3D):
/// quieter further from the [`AudioListener3D`], and panned to the side
/// it's on. A looping one (a campfire, an engine) plays while the object
/// is active, following it and the listener; a one-shot plays where the
/// object is when it starts (`play_on_start`) or a script calls
/// `ctx.play(me)`. `ctx.stop_audio(me)` stops a loop.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct AudioSource3D {
    /// A `.wav` (16-bit PCM).
    pub clip: Handle<AudioClip>,
    /// Percent: 100 is the file's own loudness.
    #[reflect(range(0, 200))]
    pub volume: u8,
    /// Percent: 200 plays an octave up and twice as fast.
    #[reflect(range(25, 400))]
    pub pitch: u16,
    pub play_on_start: bool,
    /// Plays over and over until stopped or the object goes.
    pub looping: bool,
    /// Percent: 0 is plain 2D sound (full volume, centred), 100 is fully
    /// placed in 3D.
    #[reflect(range(0, 100))]
    pub spatial_blend: u8,
    /// Full volume this close, in units.
    #[reflect(range(0, 10000))]
    pub min_distance: Fx,
    /// Where the fade ends, in units: silent here with `Linear`.
    #[reflect(range(0, 10000))]
    pub max_distance: Fx,
    pub rolloff: Rolloff,
    /// Percent: how much a looping sound's pitch rises as it and the
    /// listener close in, and falls as they part. 0 for none.
    #[reflect(range(0, 500))]
    pub doppler: u16,
    /// Whether a looping sound is playing: set by `play_on_start`,
    /// `ctx.play` and `ctx.stop_audio`.
    #[reflect(skip)]
    pub playing: bool,
}

impl Default for AudioSource3D {
    fn default() -> Self {
        let spatial = Spatial3D::default();
        AudioSource3D {
            clip: Handle::NONE,
            volume: 100,
            pitch: 100,
            play_on_start: true,
            looping: false,
            spatial_blend: spatial.blend,
            min_distance: spatial.min_distance,
            max_distance: spatial.max_distance,
            rolloff: spatial.rolloff,
            doppler: 100,
            playing: false,
        }
    }
}

impl AudioSource3D {
    pub fn spatial(&self) -> Spatial3D {
        Spatial3D {
            blend: self.spatial_blend,
            min_distance: self.min_distance,
            max_distance: self.max_distance,
            rolloff: self.rolloff,
        }
    }
}

/// An [`AudioSource3D`] with `play_on_start` plays (or starts looping) when
/// its object appears.
impl reign::behaviour::Behaviour<World> for AudioSource3D {
    fn start(ctx: &mut Ctx, me: ObjectId) {
        if ctx.get::<AudioSource3D>(me).is_some_and(|s| s.play_on_start) {
            ctx.play(me);
        }
    }
}

/// How much quieter a sound right behind the listener is than one in
/// front: a small cue for which way it is, as stereo can't tell.
const BEHIND: f32 = 0.2;

/// How fast sound travels, in units (metres) a second, for doppler.
const SPEED_OF_SOUND: f32 = 343.0;

/// Where sound is heard from and which way is right.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Listener {
    pub position: Vec3,
    /// Unit length.
    pub right: Vec3,
    /// Unit length: the way the listener faces.
    pub forward: Vec3,
}

impl Listener {
    /// The scene's [`AudioListener3D`], or the camera 3D is drawn through.
    pub fn of(scene: &Scene) -> Listener {
        if let Some((id, _)) = scene
            .iter::<AudioListener3D>()
            .filter(|(id, _)| crate::seat::is_local_view(scene, *id))
            .min_by_key(|(id, _)| *id)
        {
            return Listener::from_matrix(&world_matrix(scene, id));
        }
        let camera = scene_camera(scene);
        let forward = (camera.target - camera.eye).normalize();
        Listener::facing(camera.eye, forward, camera.up)
    }

    /// An object's listener: it faces its -z, with +y up.
    pub fn from_matrix(m: &Mat4) -> Listener {
        let forward = m.transform_vector(-Vec3::Z).normalize();
        Listener::facing(m.transform_point(Vec3::ZERO), forward, m.transform_vector(Vec3::Y))
    }

    fn facing(position: Vec3, forward: Vec3, up: Vec3) -> Listener {
        let mut right = forward.cross(up);
        if right.length() < 1e-5 {
            // Looking straight up or down: any level right will do.
            right = forward.cross(Vec3::Z);
        }
        Listener { position, right: right.normalize(), forward }
    }
}

/// How loud a sound `distance` away is, 0 to 1, by its rolloff.
pub fn attenuation(distance: f32, min: f32, max: f32, rolloff: Rolloff) -> f32 {
    let min = min.max(1e-3);
    let max = max.max(min);
    let distance = distance.max(0.0);
    match rolloff {
        Rolloff::Logarithmic => min / distance.clamp(min, max),
        Rolloff::Linear if max <= min => f32::from(u8::from(distance <= min)),
        Rolloff::Linear => 1.0 - ((distance - min) / (max - min)).clamp(0.0, 1.0),
    }
}

/// A sound at `at` as the listener hears it: (gain 0 to 1, pan -1 left to
/// 1 right).
pub fn spatialize(listener: &Listener, at: Vec3, spatial: &Spatial3D) -> (f32, f32) {
    let blend = f32::from(spatial.blend.min(100)) / 100.0;
    let min = spatial.min_distance.to_f32();
    let offset = at - listener.position;
    let distance = offset.length();
    let (pan, behind) = if distance < 1e-4 {
        (0.0, 0.0)
    } else {
        let dir = offset * (1.0 / distance);
        // Inside half the min distance the sound drifts to the middle, so
        // one passing through the listener doesn't jump side to side.
        let near = (distance / (min.max(1e-3) * 0.5)).min(1.0);
        (dir.dot(listener.right).clamp(-1.0, 1.0) * near, (-dir.dot(listener.forward)).max(0.0))
    };
    let heard = attenuation(distance, min, spatial.max_distance.to_f32(), spatial.rolloff)
        * (1.0 - BEHIND * behind);
    ((1.0 - blend) + blend * heard, pan * blend)
}

/// The pitch change for a sound whose distance from the listener grows by
/// `speed` units a second (negative closing in), at `level` (1 is
/// natural): above 1 coming closer, below going away.
pub fn doppler(speed: f32, level: f32) -> f32 {
    let speed = (speed * level).clamp(-SPEED_OF_SOUND * 0.5, SPEED_OF_SOUND * 0.5);
    SPEED_OF_SOUND / (SPEED_OF_SOUND + speed)
}

/// What [`Loops`] plays through: the audio output, or a mixer in tests.
pub trait Voices {
    /// Starts `clip` (NONE if it can't play).
    fn start(&mut self, clip: Guid, gain: f32, pan: f32, pitch: f32, looping: bool) -> VoiceId;
    fn set(&mut self, voice: VoiceId, gain: f32, pan: f32, pitch: f32);
    fn stop(&mut self, voice: VoiceId);
}

/// A looping source's sound.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Loop {
    clip: Guid,
    voice: VoiceId,
    /// From the listener at the last update, for doppler.
    distance: f32,
    /// The doppler pitch, eased towards its target so a teleport doesn't
    /// chirp.
    doppler: f32,
}

/// The looping [`AudioSource3D`]s playing, by object: presentation, kept
/// beside the audio output and never in the game's state.
#[derive(Debug, Default)]
pub struct Loops {
    playing: BTreeMap<ObjectId, Loop>,
    /// The scene they're in ([`World::scenes_entered`]): a new one stops them.
    scene: Option<u32>,
}

impl Loops {
    /// Brings the sounds in line with the scene, once a tick: starts loops
    /// that began, moves the rest with their objects and the listener,
    /// and stops those whose object went, was deactivated or stopped.
    pub fn sync(&mut self, scene: &Scene, entered: u32, out: &mut impl Voices) {
        if self.scene != Some(entered) {
            self.stop_all(out);
            self.scene = Some(entered);
        }
        let wanted: Vec<_> = scene
            .iter::<AudioSource3D>()
            .filter(|(_, s)| s.looping && s.playing && !s.clip.is_none())
            .collect();
        if wanted.is_empty() && self.playing.is_empty() {
            return;
        }
        let listener = Listener::of(scene);
        let mut seen = BTreeSet::new();
        for (id, source) in wanted {
            seen.insert(id);
            let at = world_matrix(scene, id).transform_point(Vec3::ZERO);
            let (gain, pan) = spatialize(&listener, at, &source.spatial());
            let gain = gain * f32::from(source.volume) / 100.0;
            let pitch = f32::from(source.pitch) / 100.0;
            let distance = (at - listener.position).length();
            match self.playing.get_mut(&id) {
                Some(l) if l.clip == source.clip.guid => {
                    let speed = (distance - l.distance) * TICKS_PER_SECOND as f32;
                    let target = doppler(speed, f32::from(source.doppler) / 100.0);
                    l.doppler += (target - l.doppler) * 0.25;
                    l.distance = distance;
                    if l.voice != VoiceId::NONE {
                        out.set(l.voice, gain, pan, pitch * l.doppler);
                    }
                }
                old => {
                    if let Some(old) = old {
                        out.stop(old.voice);
                    }
                    let voice = out.start(source.clip.guid, gain, pan, pitch, true);
                    let clip = source.clip.guid;
                    self.playing.insert(id, Loop { clip, voice, distance, doppler: 1.0 });
                }
            }
        }
        self.playing.retain(|id, l| {
            let keep = seen.contains(id);
            if !keep {
                out.stop(l.voice);
            }
            keep
        });
    }

    /// Stops every loop.
    pub fn stop_all(&mut self, out: &mut impl Voices) {
        for l in std::mem::take(&mut self.playing).into_values() {
            out.stop(l.voice);
        }
    }

    /// Forgets every loop, for when the output was silenced already.
    pub fn forget(&mut self) {
        self.playing.clear();
        self.scene = None;
    }

    /// The voice playing for an object's looping source.
    pub fn voice(&self, id: ObjectId) -> Option<VoiceId> {
        self.playing.get(&id).map(|l| l.voice)
    }

    pub fn len(&self) -> usize {
        self.playing.len()
    }

    pub fn is_empty(&self) -> bool {
        self.playing.is_empty()
    }
}

/// A position for presentation.
pub fn vec3(at: FxVec3) -> Vec3 {
    let [x, y, z] = at.to_f32();
    Vec3::new(x, y, z)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene3d::Transform3D;
    use reign::audio::{Bus, Clip, Mixer};

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    fn wav(frames: usize) -> Vec<u8> {
        let samples: Vec<u8> = (0..frames).flat_map(|_| 8000i16.to_le_bytes()).collect();
        let mut out = Vec::new();
        out.extend(b"RIFF");
        out.extend((36 + samples.len() as u32).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16u32.to_le_bytes());
        out.extend(1u16.to_le_bytes()); // PCM
        out.extend(1u16.to_le_bytes()); // mono
        out.extend(1000u32.to_le_bytes());
        out.extend(2000u32.to_le_bytes()); // bytes a second
        out.extend(2u16.to_le_bytes()); // bytes a sample
        out.extend(16u16.to_le_bytes());
        out.extend(b"data");
        out.extend((samples.len() as u32).to_le_bytes());
        out.extend(samples);
        out
    }

    #[test]
    fn attenuation_is_full_inside_min_and_follows_each_rolloff_to_max() {
        use Rolloff::*;
        for rolloff in [Logarithmic, Linear] {
            assert_eq!(attenuation(0.0, 2.0, 20.0, rolloff), 1.0);
            assert_eq!(attenuation(2.0, 2.0, 20.0, rolloff), 1.0);
        }
        // Logarithmic: min / distance, half as loud twice as far...
        assert!(close(attenuation(4.0, 2.0, 20.0, Logarithmic), 0.5));
        assert!(close(attenuation(8.0, 2.0, 20.0, Logarithmic), 0.25));
        // ...held from max on, as in Unity.
        assert!(close(attenuation(20.0, 2.0, 20.0, Logarithmic), 0.1));
        assert!(close(attenuation(1000.0, 2.0, 20.0, Logarithmic), 0.1));
        // Linear: a straight line to silence at max.
        assert!(close(attenuation(11.0, 2.0, 20.0, Linear), 0.5));
        assert!(close(attenuation(15.5, 2.0, 20.0, Linear), 0.25));
        assert_eq!(attenuation(20.0, 2.0, 20.0, Linear), 0.0);
        assert_eq!(attenuation(500.0, 2.0, 20.0, Linear), 0.0);
        // Nonsense settings stay finite.
        for (min, max) in [(0.0, 0.0), (5.0, 1.0), (-1.0, -1.0)] {
            for rolloff in [Logarithmic, Linear] {
                let a = attenuation(3.0, min, max, rolloff);
                assert!(a.is_finite() && (0.0..=1.0).contains(&a), "{min} {max} {a}");
            }
        }
    }

    fn listener_at_origin(degrees_y: i32) -> (Scene, ObjectId) {
        let mut scene = Scene::new();
        let ear = scene.spawn("Ears");
        let mut t = Transform3D::default();
        t.rotation.y = Fx::from_px(degrees_y);
        scene.insert(ear, t);
        scene.insert(ear, AudioListener3D {});
        (scene, ear)
    }

    #[test]
    fn pan_follows_the_listeners_right_and_turns_with_it() {
        let spatial = Spatial3D::default();
        let right = Vec3::new(5.0, 0.0, 0.0);
        let (scene, _) = listener_at_origin(0);
        let listener = Listener::of(&scene);
        let (gain, pan) = spatialize(&listener, right, &spatial);
        assert!(close(pan, 1.0), "{pan}");
        assert!(close(gain, 0.2), "{gain}");
        let (_, pan) = spatialize(&listener, Vec3::new(-5.0, 0.0, 0.0), &spatial);
        assert!(close(pan, -1.0), "{pan}");
        let (ahead, pan) = spatialize(&listener, Vec3::new(0.0, 0.0, -5.0), &spatial);
        assert!(close(pan, 0.0), "straight ahead is centred: {pan}");
        let (behind, _) = spatialize(&listener, Vec3::new(0.0, 0.0, 5.0), &spatial);
        assert!(behind < ahead, "behind is a little quieter: {behind} {ahead}");

        // Turned round, the same sound is on the left.
        let (scene, _) = listener_at_origin(180);
        let (_, pan) = spatialize(&Listener::of(&scene), right, &spatial);
        assert!(close(pan, -1.0), "{pan}");

        // A quarter turn left (+90 about y) faces -x: the sound is behind.
        let (scene, _) = listener_at_origin(90);
        let (_, pan) = spatialize(&Listener::of(&scene), right, &spatial);
        assert!(pan.abs() < 1e-3, "{pan}");

        // Spatial blend 0 is plain 2D; 50 is half way.
        let flat = Spatial3D { blend: 0, ..spatial };
        assert_eq!(spatialize(&listener, right, &flat), (1.0, 0.0));
        let half = Spatial3D { blend: 50, ..spatial };
        let (gain, pan) = spatialize(&listener, right, &half);
        assert!(close(gain, 0.6) && close(pan, 0.5), "{gain} {pan}");
    }

    #[test]
    fn without_a_listener_sound_is_heard_from_the_camera() {
        let mut scene = Scene::new();
        let camera = scene.spawn("Main Camera");
        let mut t = Transform3D::at(FxVec3::from_units(10, 0, 0));
        t.rotation.y = Fx::from_px(180);
        scene.insert(camera, t);
        scene.insert(camera, crate::scene3d::Camera3D::default());
        let listener = Listener::of(&scene);
        assert!((listener.position - Vec3::new(10.0, 0.0, 0.0)).length() < 1e-4);
        // Facing +z, so +x is on its left.
        let (_, pan) = spatialize(&listener, Vec3::new(15.0, 0.0, 0.0), &Spatial3D::default());
        assert!(close(pan, -1.0), "{pan}");
    }

    #[test]
    fn doppler_rises_closing_in_and_falls_moving_apart() {
        assert_eq!(doppler(0.0, 1.0), 1.0);
        assert!(doppler(-30.0, 1.0) > 1.0);
        assert!(doppler(30.0, 1.0) < 1.0);
        assert_eq!(doppler(30.0, 0.0), 1.0);
        assert!((0.5..=2.0).contains(&doppler(1e9, 5.0)));
        assert!((0.5..=2.0).contains(&doppler(-1e9, 5.0)));
    }

    /// The real mixer, with what was asked of it written down.
    struct Recorder {
        mixer: Mixer,
        clip: Clip,
        started: usize,
        sets: Vec<(VoiceId, f32, f32)>,
    }

    impl Voices for Recorder {
        fn start(&mut self, _: Guid, gain: f32, pan: f32, pitch: f32, looping: bool) -> VoiceId {
            self.started += 1;
            self.mixer.play(&self.clip, Bus::Effects, gain, pan, pitch, looping)
        }
        fn set(&mut self, voice: VoiceId, gain: f32, pan: f32, pitch: f32) {
            self.sets.push((voice, gain, pan));
            self.mixer.set_voice(voice, gain, pan, pitch);
        }
        fn stop(&mut self, voice: VoiceId) {
            self.mixer.stop_voice(voice);
        }
    }

    #[test]
    fn looping_sources_start_once_follow_the_listener_and_stop_when_gone() {
        let mut out = Recorder {
            mixer: Mixer::new(1000),
            clip: Clip::wav(&wav(100)).unwrap(),
            started: 0,
            sets: Vec::new(),
        };
        let (mut scene, ear) = listener_at_origin(0);
        let fire = scene.spawn("Campfire");
        scene.insert(fire, Transform3D::at(FxVec3::from_units(4, 0, 0)));
        let source = AudioSource3D {
            clip: Handle::new(Guid(7)),
            looping: true,
            playing: true,
            ..AudioSource3D::default()
        };
        scene.insert(fire, source.clone());
        // A one-shot and a stopped loop are not Loops' business.
        let shot = scene.spawn("Shot");
        scene.insert(shot, AudioSource3D { clip: Handle::new(Guid(8)), ..source.clone() });
        scene.get_mut::<AudioSource3D>(shot).unwrap().looping = false;
        let idle = scene.spawn("Idle");
        scene.insert(idle, AudioSource3D { playing: false, ..source.clone() });

        let mut loops = Loops::default();
        for _ in 0..10 {
            loops.sync(&scene, 1, &mut out);
        }
        assert_eq!(out.started, 1, "started once");
        assert_eq!(loops.len(), 1);
        assert_eq!(out.mixer.voice_count(), 1, "one voice");
        let voice = loops.voice(fire).unwrap();
        assert!(out.mixer.is_playing(voice));
        let &(v, near, pan) = out.sets.last().unwrap();
        assert_eq!(v, voice);
        assert!(close(near, 0.25) && close(pan, 1.0), "{near} {pan}");

        // The listener walks away and turns round: quieter, and on the left.
        let t = scene.get_mut::<Transform3D>(ear).unwrap();
        t.position.x = Fx::from_px(-4);
        t.rotation.y = Fx::from_px(180);
        loops.sync(&scene, 1, &mut out);
        let &(_, far, pan) = out.sets.last().unwrap();
        assert!(close(far, 0.125) && close(pan, -1.0), "{far} {pan}");
        assert_eq!(loops.voice(fire), Some(voice), "the same voice, updated");
        assert_eq!(out.started, 1);
        assert!(out.mixer.next_frame()[0] > 0.0, "a loop is heard");

        // Stopping it from a script, then starting it again.
        scene.get_mut::<AudioSource3D>(fire).unwrap().playing = false;
        loops.sync(&scene, 1, &mut out);
        assert!(loops.is_empty() && out.mixer.voice_count() == 0);
        scene.get_mut::<AudioSource3D>(fire).unwrap().playing = true;
        loops.sync(&scene, 1, &mut out);
        assert_eq!((out.started, out.mixer.voice_count()), (2, 1));

        // A new scene stops it (and starts the new scene's own).
        loops.sync(&scene, 2, &mut out);
        assert_eq!((out.started, out.mixer.voice_count()), (3, 1));

        // Despawned: stopped and silent.
        scene.despawn(fire);
        loops.sync(&scene, 2, &mut out);
        assert!(loops.is_empty());
        assert_eq!(out.mixer.voice_count(), 0);
        for _ in 0..20 {
            assert_eq!(out.mixer.next_frame(), [0.0; 2]);
        }
    }

    /// Calls `ctx.play_sound3d` on tick 2 and stops the campfire on tick 3.
    #[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
    #[serde(default)]
    struct Shouter {}

    impl reign::behaviour::Behaviour<World> for Shouter {
        fn fixed_update(ctx: &mut Ctx, _: ObjectId) {
            if ctx.tick() == 2 {
                ctx.play_sound3d("sounds/blip.wav", FxVec3::from_units(3, 0, -4));
            }
            if ctx.tick() == 3
                && let Some(fire) = ctx.find("Campfire")
            {
                ctx.stop_audio(fire);
            }
        }
    }

    #[test]
    fn sounds_in_3d_are_listed_by_simulate_and_old_audio_sources_are_unchanged() {
        use crate::headless::{Json, Simulation, simulate};
        use crate::runtime::Scripts;
        use reign::assets::AssetDb;
        let dir = std::env::temp_dir().join(format!("reign-audio3d-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let project = crate::editor::Project::open(dir.clone()).expect("project opens");
        std::fs::create_dir_all(project.assets().join("sounds")).unwrap();
        std::fs::write(project.assets().join("sounds/blip.wav"), wav(64)).unwrap();
        let guid = AssetDb::loose(project.assets()).unwrap().guid("sounds/blip.wav").unwrap();
        let scene = format!(
            r#"(version: 1, objects: [
            (id: (0, 0), name: "Shouter", components: {{"Shouter": ()}}),
            (id: (1, 0), name: "Old", components: {{"AudioSource": (clip: "{guid}", volume: 60, spatial: true)}}),
            (id: (2, 0), name: "Bang", components: {{
                "Transform3D": (position: (x: "1.5", y: "0", z: "2")),
                "AudioSource3D": (clip: "{guid}", min_distance: "2", rolloff: Linear),
            }}),
            (id: (3, 0), name: "Campfire", components: {{
                "Transform3D": (),
                "AudioSource3D": (clip: "{guid}", looping: true),
            }}),
        ])"#
        );
        std::fs::write(project.scenes().join("main.scene.ron"), scene).unwrap();
        let db = AssetDb::loose(project.assets()).expect("assets load");
        assert_eq!(db.guid("sounds/blip.wav"), Some(guid));
        let scripts = Scripts {
            project: None,
            register: |r| {
                r.register::<Shouter>();
            },
            behaviours: |b| {
                b.behaviour::<Shouter>();
            },
            transport: None,
        };
        let registry = crate::player::registry(&scripts);
        let load = || crate::player::load_scene(&db, &registry, "scenes/main.scene.ron").unwrap();
        let sim = Simulation { ticks: 4, ..Simulation::default() };
        let out = simulate(&db, load(), "main", &scripts, &sim);
        let text = out.pretty();
        let Json::Map(fields) = &out else { panic!() };
        let Json::List(sounds) = &fields.iter().find(|(k, _)| *k == "sounds").unwrap().1 else {
            panic!("{text}")
        };
        let blip = || Json::Str("sounds/blip.wav".into());
        let at = |x: &str, z: &str| {
            Json::List(vec![
                Json::Number(x.into()),
                Json::Number("0".into()),
                Json::Number(z.into()),
            ])
        };
        let expected = [
            // The old 2D source, as before: no 2D camera, so panned from
            // the middle of the view.
            Json::Map(vec![("tick", Json::Int(0)), ("sound", blip()), ("pan", Json::Int(-100))]),
            // The one-shot 3D source plays where it is as it starts; the
            // loop sends nothing.
            Json::Map(vec![("tick", Json::Int(0)), ("sound", blip()), ("at", at("1.5", "2"))]),
            Json::Map(vec![("tick", Json::Int(2)), ("sound", blip()), ("at", at("3", "-4"))]),
        ];
        assert_eq!(sounds, &expected, "{text}");
        assert_eq!(simulate(&db, load(), "main", &scripts, &sim), out, "the same every time");

        // The loop is playing, for Loops to hear; ctx.stop_audio stops it.
        let mut world = World::new(load());
        let behaviours = crate::player::behaviours(&scripts);
        let schedule = crate::runtime::schedule();
        let frame = reign::core::InputFrame::default();
        let fire = world.scene.ids().find(|&id| world.scene.name(id) == Some("Campfire")).unwrap();
        let playing = |world: &World| world.scene.get::<AudioSource3D>(fire).unwrap().playing;
        assert!(!playing(&world));
        for _ in 0..3 {
            crate::runtime::tick(&mut world, frame, &behaviours, &schedule, &registry, Some(&db));
            assert!(playing(&world), "started by play_on_start");
        }
        crate::runtime::tick(&mut world, frame, &behaviours, &schedule, &registry, Some(&db));
        assert!(!playing(&world), "stopped by ctx.stop_audio");
        let old = world.scene.ids().find(|&id| world.scene.name(id) == Some("Old")).unwrap();
        assert_eq!(
            world.scene.get::<crate::components::AudioSource>(old),
            Some(&crate::components::AudioSource {
                clip: Handle::new(guid),
                volume: 60,
                play_on_start: true,
                spatial: true,
            }),
            "old AudioSources load as they did"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
