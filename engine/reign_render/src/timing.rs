//! GPU time by pass, for `--bench` and profiling: each render and compute
//! pass writes a timestamp as it starts and ends, and [`read`] turns them
//! into milliseconds by pass name.
//!
//! A pass's own start to end isn't its cost on GPUs that overlap passes
//! (Apple's start the next while the last finishes, so a pass's span
//! includes waiting): [`PassTime::added`] is how far each pushed the
//! frame's end on, and those add up to the frame.
//!
//! Off unless [`enable`] is called (it needs the device's timestamp
//! queries), and then only on the thread that draws. Passes started while
//! it's on are timed up to [`MAX_PASSES`] a frame; past that they aren't.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// The most passes one frame times.
pub const MAX_PASSES: u32 = 128;

struct Timer {
    /// Made once and kept for the program's life, so passes can name it
    /// without borrowing from anything.
    set: &'static wgpu::QuerySet,
    resolve: wgpu::Buffer,
    read: wgpu::Buffer,
    /// This frame's passes, in the order their queries were written.
    labels: Vec<String>,
    /// The last resolved frame's.
    resolved: Vec<String>,
    period: f32,
    /// Reads frames back without waiting, for `--profile`.
    live: Option<Live>,
}

/// Frames on their way back from the GPU.
#[derive(Default)]
struct Live {
    free: Vec<wgpu::Buffer>,
    /// Copied into by the frame being recorded.
    recorded: Option<(wgpu::Buffer, Vec<String>)>,
    waiting: Vec<Waiting>,
}

struct Waiting {
    buffer: wgpu::Buffer,
    labels: Vec<String>,
    mapped: Arc<AtomicBool>,
}

/// At most this many frames wait to be read; more aren't timed.
const LIVE_FRAMES: usize = 6;

thread_local! {
    static TIMER: RefCell<Option<Timer>> = const { RefCell::new(None) };
}

/// Starts timing passes, if the device can.
pub fn enable(device: &wgpu::Device, queue: &wgpu::Queue) -> bool {
    if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
        return false;
    }
    let set: &'static wgpu::QuerySet =
        Box::leak(Box::new(device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("pass timestamps"),
            ty: wgpu::QueryType::Timestamp,
            count: MAX_PASSES * 2,
        })));
    let bytes = u64::from(MAX_PASSES) * 2 * 8;
    let buffer = |label, usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: bytes,
            usage,
            mapped_at_creation: false,
        })
    };
    use wgpu::BufferUsages as U;
    let timer = Timer {
        set,
        resolve: buffer("pass timestamps resolved", U::QUERY_RESOLVE | U::COPY_SRC),
        read: buffer("pass timestamps read", U::COPY_DST | U::MAP_READ),
        labels: Vec::new(),
        resolved: Vec::new(),
        period: queue.get_timestamp_period(),
        live: None,
    };
    TIMER.with(|t| *t.borrow_mut() = Some(timer));
    true
}

/// Whether passes are being timed.
pub fn enabled() -> bool {
    TIMER.with(|t| t.borrow().is_some())
}

/// The next pair of queries, for a pass called `label`.
fn next(label: &str) -> Option<(&'static wgpu::QuerySet, u32)> {
    TIMER.with(|t| {
        let mut t = t.borrow_mut();
        let t = t.as_mut()?;
        let n = t.labels.len() as u32;
        if n >= MAX_PASSES {
            return None;
        }
        t.labels.push(label.to_owned());
        Some((t.set, n * 2))
    })
}

/// A render pass's timestamps, when timing.
pub fn render(label: &str) -> Option<wgpu::RenderPassTimestampWrites<'static>> {
    next(label).map(|(query_set, at)| wgpu::RenderPassTimestampWrites {
        query_set,
        beginning_of_pass_write_index: Some(at),
        end_of_pass_write_index: Some(at + 1),
    })
}

/// A compute pass's timestamps, when timing.
pub fn compute(label: &str) -> Option<wgpu::ComputePassTimestampWrites<'static>> {
    next(label).map(|(query_set, at)| wgpu::ComputePassTimestampWrites {
        query_set,
        beginning_of_pass_write_index: Some(at),
        end_of_pass_write_index: Some(at + 1),
    })
}

/// Copies the frame's timestamps out, at the end of its last encoder, and
/// starts the next frame's afresh.
pub fn resolve(encoder: &mut wgpu::CommandEncoder) {
    TIMER.with(|t| {
        let mut t = t.borrow_mut();
        let Some(t) = t.as_mut() else { return };
        t.resolved = std::mem::take(&mut t.labels);
        let n = t.resolved.len() as u32 * 2;
        if n == 0 {
            return;
        }
        encoder.resolve_query_set(t.set, 0..n, &t.resolve, 0);
        if let Some(live) = &mut t.live {
            if let Some(buffer) = live.free.pop() {
                encoder.copy_buffer_to_buffer(&t.resolve, 0, &buffer, 0, u64::from(n) * 8);
                live.recorded = Some((buffer, std::mem::take(&mut t.resolved)));
            }
            return;
        }
        encoder.copy_buffer_to_buffer(&t.resolve, 0, &t.read, 0, u64::from(n) * 8);
    });
}

/// Times passes from now on without ever waiting for the GPU: finished
/// frames go to [`reign_profile::sample`] as `pass name`, and their whole
/// span as `frame`. Does nothing the second time.
pub fn watch(device: &wgpu::Device, queue: &wgpu::Queue) {
    if !enabled() && !enable(device, queue) {
        return;
    }
    TIMER.with(|t| {
        let mut t = t.borrow_mut();
        let Some(t) = t.as_mut() else { return };
        let live = t.live.get_or_insert_with(|| Live {
            free: (0..LIVE_FRAMES)
                .map(|_| {
                    device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("pass timestamps read"),
                        size: u64::from(MAX_PASSES) * 16,
                        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                        mapped_at_creation: false,
                    })
                })
                .collect(),
            ..Default::default()
        });
        let _ = device.poll(wgpu::PollType::Poll);
        let mut i = 0;
        while i < live.waiting.len() {
            if !live.waiting[i].mapped.load(Ordering::Acquire) {
                i += 1;
                continue;
            }
            let w = live.waiting.remove(i);
            let stamps: Option<Vec<u64>> = w
                .buffer
                .slice(..w.labels.len() as u64 * 16)
                .get_mapped_range()
                .ok()
                .map(|view| bytemuck::pod_collect_to_vec(&view[..]));
            w.buffer.unmap();
            live.free.push(w.buffer);
            let Some(stamps) = stamps else { continue };
            let passes = pass_times(w.labels, &stamps, t.period);
            let end = passes.iter().map(|p| p.end).fold(0.0, f64::max);
            reign_profile::sample("frame", end);
            // Passes of one name (four shadow maps) count together.
            let mut sums = std::collections::BTreeMap::<String, f64>::new();
            for p in passes {
                *sums.entry(p.label).or_default() += p.added;
            }
            for (label, ms) in sums {
                reign_profile::sample(&label, ms);
            }
        }
    });
}

/// After the frame [`resolve`] ended is submitted: asks for its times.
pub fn submitted() {
    TIMER.with(|t| {
        let mut t = t.borrow_mut();
        let Some(live) = t.as_mut().and_then(|t| t.live.as_mut()) else { return };
        let Some((buffer, labels)) = live.recorded.take() else { return };
        let mapped = Arc::new(AtomicBool::new(false));
        let done = mapped.clone();
        buffer.slice(..labels.len() as u64 * 16).map_async(wgpu::MapMode::Read, move |r| {
            done.store(r.is_ok(), Ordering::Release);
        });
        live.waiting.push(Waiting { buffer, labels, mapped });
    });
}

/// Each pass's times from its two stamps, `period` nanoseconds a step.
fn pass_times(labels: Vec<String>, stamps: &[u64], period: f32) -> Vec<PassTime> {
    let ms = 1e-6 * f64::from(period);
    let first = stamps[0];
    let spans: Vec<(f64, f64)> = (0..labels.len())
        .map(|i| {
            let start = stamps[i * 2].saturating_sub(first) as f64 * ms;
            // A missing end stamp reads as zero: the pass's start.
            let end = (stamps[i * 2 + 1].saturating_sub(first) as f64 * ms).max(start);
            (start, end)
        })
        .collect();
    labels
        .into_iter()
        .zip(added(&spans))
        .zip(spans)
        .map(|((label, added), (start, end))| PassTime { label, start, end, added })
        .collect()
}

/// One pass's time in a frame.
#[derive(Clone, Debug, PartialEq)]
pub struct PassTime {
    pub label: String,
    /// When it started and ended, in milliseconds from the frame's first
    /// pass starting.
    pub start: f64,
    pub end: f64,
    /// How far it moved the frame's end on: its end less the latest end of
    /// the passes before it (none, if it finished earlier).
    pub added: f64,
}

/// Each pass's [`PassTime::added`], from the start and end stamps in order.
fn added(spans: &[(f64, f64)]) -> Vec<f64> {
    let mut latest = 0.0_f64;
    spans
        .iter()
        .map(|&(_, end)| {
            let added = (end - latest).max(0.0);
            latest = latest.max(end);
            added
        })
        .collect()
}

/// The last resolved frame's passes, in order; waits for the GPU.
pub fn read(device: &wgpu::Device) -> Vec<PassTime> {
    TIMER.with(|t| {
        let mut t = t.borrow_mut();
        let Some(t) = t.as_mut() else { return Vec::new() };
        let labels = std::mem::take(&mut t.resolved);
        if labels.is_empty() {
            return Vec::new();
        }
        let bytes = labels.len() as u64 * 16;
        let slice = t.read.slice(..bytes);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        if !matches!(rx.recv(), Ok(Ok(()))) {
            return Vec::new();
        }
        let stamps: Vec<u64> = match slice.get_mapped_range() {
            Ok(view) => bytemuck::pod_collect_to_vec(&view[..]),
            Err(_) => return Vec::new(),
        };
        t.read.unmap();
        pass_times(labels, &stamps, t.period)
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn overlapping_passes_add_only_what_they_extend_the_frame_by() {
        // The second starts before the first ends; the third ends inside
        // the second; the fourth starts after a gap.
        let spans = [(0.0, 4.0), (1.0, 5.0), (2.0, 4.5), (6.0, 7.0)];
        assert_eq!(super::added(&spans), vec![4.0, 1.0, 0.0, 2.0]);
        let total: f64 = super::added(&spans).iter().sum();
        assert_eq!(total, 7.0);
    }
}
