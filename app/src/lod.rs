//! Simplified meshes for [`crate::scene3d::LodGroup`] levels, made on
//! worker threads so a scene full of models opens without a pause: until
//! a level is ready its object draws with the full mesh.

use std::collections::HashSet;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use reign::assets::Guid;
use reign::render::MeshData;

use crate::scene3d::Shape;

/// Which simplified mesh: the model (or shape) and its detail in percent.
pub type LodKey = (Guid, Shape, u8);

/// A simplified mesh, done: what it was made for, the model's version it
/// was made from, and whether it's worth keeping (`None` when it came out
/// nearly as detailed as the original, which then draws instead).
pub struct Built {
    pub key: LodKey,
    pub version: u32,
    pub mesh: Option<MeshData>,
}

struct Job {
    key: LodKey,
    version: u32,
    data: Arc<MeshData>,
}

/// The worker threads and what they're making.
pub struct LodBuilder {
    jobs: Sender<Job>,
    done: Receiver<Built>,
    pending: HashSet<(LodKey, u32)>,
}

impl Default for LodBuilder {
    fn default() -> Self {
        let (jobs, inbox) = channel::<Job>();
        let (outbox, done) = channel();
        let inbox = Arc::new(Mutex::new(inbox));
        let workers = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(1, 6);
        for i in 0..workers {
            let inbox = Arc::clone(&inbox);
            let outbox = outbox.clone();
            let spawned =
                std::thread::Builder::new().name(format!("reign-lod-{i}")).spawn(move || {
                    loop {
                        let job = { inbox.lock().ok().and_then(|rx| rx.recv().ok()) };
                        let Some(job) = job else { return };
                        let ratio = f32::from(job.key.2) / 100.0;
                        let low = job.data.simplified(ratio);
                        // Barely simpler: not worth its own mesh (or batch).
                        let worth = low.indices.len() * 10 < job.data.indices.len() * 9;
                        let built = Built {
                            key: job.key,
                            version: job.version,
                            mesh: worth.then_some(low),
                        };
                        if outbox.send(built).is_err() {
                            return;
                        }
                    }
                });
            if let Err(e) = spawned {
                log::warn!("couldn't start a level-of-detail worker: {e}");
            }
        }
        LodBuilder { jobs, done, pending: HashSet::new() }
    }
}

impl LodBuilder {
    /// Asks for `key` at `version`, made from `data`, unless it's already
    /// on its way.
    pub fn request(&mut self, key: LodKey, version: u32, data: impl FnOnce() -> Option<MeshData>) {
        if self.pending.contains(&(key, version)) {
            return;
        }
        let Some(data) = data() else { return };
        self.pending.insert((key, version));
        let _ = self.jobs.send(Job { key, version, data: Arc::new(data) });
    }

    /// Whether any are still being made.
    pub fn busy(&self) -> bool {
        !self.pending.is_empty()
    }

    /// The ones finished since the last call; with `wait`, blocks until
    /// none are left.
    pub fn finished(&mut self, wait: bool) -> Vec<Built> {
        let mut out = Vec::new();
        loop {
            let next = if wait && !self.pending.is_empty() {
                self.done.recv().ok()
            } else {
                self.done.try_recv().ok()
            };
            let Some(built) = next else { break };
            self.pending.remove(&(built.key, built.version));
            out.push(built);
        }
        out
    }
}
