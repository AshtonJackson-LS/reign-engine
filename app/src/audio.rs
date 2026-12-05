//! Playing what a tick asks for: sounds and music, through the system's
//! audio output, and the looping 3D sounds the scene has playing
//! ([`Loops`]). The output opens the first time something plays, so a
//! game with no sound (and every test) never touches an audio device.

use std::collections::HashMap;

use reign::assets::{AssetDb, Guid};
use reign::audio::{Bus, Clip, Output, VoiceId};

use crate::audio3d::{Listener, Loops, Voices, spatialize, vec3};
use crate::runtime::{Event, World};

/// How long music takes to fade in over what was playing, in seconds.
const MUSIC_FADE: f32 = 0.5;

#[derive(Default)]
pub struct Audio {
    device: Device,
    /// Looping 3D sources playing, by object.
    loops: Loops,
}

#[derive(Default)]
struct Device {
    output: Option<Output>,
    /// The output couldn't open (no device): said once, then silent.
    unavailable: bool,
    /// Decoded sounds, with the asset version they were decoded from.
    clips: HashMap<Guid, (u32, Clip)>,
    /// The player's volume settings (master, music, effects), 0 to 1, for
    /// an output opened later.
    volumes: Option<[f32; 3]>,
}

impl Device {
    fn output(&mut self) -> Option<&Output> {
        if self.output.is_none() && !self.unavailable {
            match Output::open() {
                Ok(output) => {
                    if let Some([master, music, effects]) = self.volumes {
                        output.volumes(master, music, effects);
                    }
                    self.output = Some(output);
                }
                Err(e) => {
                    log::warn!("no sound: {e}");
                    self.unavailable = true;
                }
            }
        }
        self.output.as_ref()
    }

    fn clip(&mut self, db: &AssetDb, guid: Guid) -> Option<Clip> {
        let version = db.version(guid);
        if let Some((v, clip)) = self.clips.get(&guid)
            && *v == version
        {
            return Some(clip.clone());
        }
        let name = || db.path(guid).unwrap_or_else(|| guid.to_string());
        let bytes = match db.bytes(guid) {
            Ok(b) => b,
            Err(e) => {
                log::warn!("{}: {e}", name());
                return None;
            }
        };
        match Clip::wav(&bytes) {
            Ok(clip) => {
                self.clips.insert(guid, (version, clip.clone()));
                Some(clip)
            }
            Err(e) => {
                log::warn!("{}: {e} (sounds are 16-bit PCM .wav files)", name());
                None
            }
        }
    }
}

/// Sound effects through the output, clips from the project.
struct Effects<'a> {
    device: &'a mut Device,
    db: &'a AssetDb,
}

impl Voices for Effects<'_> {
    fn start(&mut self, clip: Guid, gain: f32, pan: f32, pitch: f32, looping: bool) -> VoiceId {
        let Some(clip) = self.device.clip(self.db, clip) else { return VoiceId::NONE };
        self.device.output().map_or(VoiceId::NONE, |output| {
            output.play(&clip, Bus::Effects, gain, pan, pitch, looping)
        })
    }

    fn set(&mut self, voice: VoiceId, gain: f32, pan: f32, pitch: f32) {
        if let Some(output) = &self.device.output {
            output.set_voice(voice, gain, pan, pitch);
        }
    }

    fn stop(&mut self, voice: VoiceId) {
        if let Some(output) = &self.device.output {
            output.stop_voice(voice);
        }
    }
}

impl Audio {
    /// Plays a tick's events, then brings the looping 3D sounds in line
    /// with the world as the tick left it. Called once a tick.
    pub fn play(&mut self, events: Vec<Event>, world: &World, db: Option<&AssetDb>) {
        let Some(db) = db else { return };
        let mut fx = Effects { device: &mut self.device, db };
        let mut listener = None;
        for event in events {
            match event {
                Event::Sound { clip, volume, pan } => {
                    let gain = f32::from(volume) / 100.0;
                    let pan = f32::from(pan) / 100.0;
                    fx.start(clip, gain, pan, 1.0, false);
                }
                Event::Sound3D { clip, volume, pitch, at, spatial } => {
                    let listener = listener.get_or_insert_with(|| Listener::of(&world.scene));
                    let (gain, pan) = spatialize(listener, vec3(at), &spatial);
                    let gain = gain * f32::from(volume) / 100.0;
                    if gain > 0.0 {
                        fx.start(clip, gain, pan, f32::from(pitch) / 100.0, false);
                    }
                }
                Event::Volumes { master, music, effects } => {
                    let v = [master, music, effects].map(|v| f32::from(v) / 100.0);
                    fx.device.volumes = Some(v);
                    // Kept for later if nothing has played yet.
                    if let Some(output) = &fx.device.output {
                        output.volumes(v[0], v[1], v[2]);
                    }
                }
                Event::Music { clip, volume } => {
                    // The mixer loops music over its length: none is no music.
                    let Some(clip) = fx.device.clip(db, clip).filter(|c| c.seconds() > 0.0) else {
                        continue;
                    };
                    if let Some(output) = fx.device.output() {
                        output.theme(&clip, f32::from(volume) / 100.0, MUSIC_FADE);
                        output.theme_playing(true);
                    }
                }
                Event::StopMusic => {
                    if let Some(output) = &fx.device.output {
                        output.theme_playing(false);
                    }
                }
                Event::Quit | Event::SceneEntered { .. } => {}
            }
        }
        self.loops.sync(&world.scene, world.scenes_entered(), &mut fx);
    }

    /// Silence: when Play stops in the editor.
    pub fn stop(&mut self) {
        if let Some(output) = &self.device.output {
            output.stop_all();
        }
        self.loops.forget();
    }
}
