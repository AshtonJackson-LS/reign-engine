//! Where a frame's time goes in the running window, for `--profile`.
//!
//! Code names what it's doing with [`scope`]; the shell calls [`frame`] once
//! a frame. Scopes nest: each has a `total` (with what ran inside it) and a
//! `self` time (without), and the `self` times of one frame, with "outside"
//! for what no scope covered, add up to the frame.
//!
//! Off until [`start`], and then a scope costs one atomic read. Only the
//! thread that called [`start`] is measured. Nothing here is ever read by
//! the simulation.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static ON: AtomicBool = AtomicBool::new(false);

thread_local! {
    static PROFILER: RefCell<Option<Profiler>> = const { RefCell::new(None) };
}

#[derive(Default, Clone, Copy)]
struct Spent {
    total: Duration,
    own: Duration,
    calls: u32,
}

struct Open {
    name: &'static str,
    since: Instant,
    /// Spent in the scopes inside this one.
    inside: Duration,
}

struct Profiler {
    /// Frames before this are loading: not counted.
    from: Instant,
    frame: Instant,
    open: Vec<Open>,
    now: BTreeMap<&'static str, Spent>,
    counts: BTreeMap<&'static str, f64>,
    frames: Vec<f64>,
    /// Each name's milliseconds in each frame it ran.
    totals: BTreeMap<&'static str, Vec<f64>>,
    owns: BTreeMap<&'static str, Vec<f64>>,
    calls: BTreeMap<&'static str, u64>,
    counted: BTreeMap<&'static str, Vec<f64>>,
    /// Milliseconds measured elsewhere (the GPU's passes), by name.
    samples: BTreeMap<String, Vec<f64>>,
}

/// Starts measuring this thread, leaving out the first `skip` (loading).
pub fn start(skip: Duration) {
    let now = Instant::now();
    PROFILER.with(|p| {
        *p.borrow_mut() = Some(Profiler {
            from: now + skip,
            frame: now,
            open: Vec::new(),
            now: BTreeMap::new(),
            counts: BTreeMap::new(),
            frames: Vec::new(),
            totals: BTreeMap::new(),
            owns: BTreeMap::new(),
            calls: BTreeMap::new(),
            counted: BTreeMap::new(),
            samples: BTreeMap::new(),
        });
    });
    ON.store(true, Ordering::Relaxed);
}

/// Whether anything is being measured.
pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Measures until the returned guard is dropped.
#[must_use = "the scope ends when this is dropped"]
pub struct Scope(bool);

/// Starts measuring `name`, until the guard is dropped.
pub fn scope(name: &'static str) -> Scope {
    if !on() {
        return Scope(false);
    }
    PROFILER.with(|p| {
        let mut p = p.borrow_mut();
        let Some(p) = p.as_mut() else { return Scope(false) };
        p.open.push(Open { name, since: Instant::now(), inside: Duration::ZERO });
        Scope(true)
    })
}

impl Drop for Scope {
    fn drop(&mut self) {
        if !self.0 {
            return;
        }
        PROFILER.with(|p| {
            let mut p = p.borrow_mut();
            let Some(p) = p.as_mut() else { return };
            let Some(open) = p.open.pop() else { return };
            let total = open.since.elapsed();
            if let Some(outer) = p.open.last_mut() {
                outer.inside += total;
            }
            let spent = p.now.entry(open.name).or_default();
            spent.total += total;
            spent.own += total.saturating_sub(open.inside);
            spent.calls += 1;
        });
    }
}

/// Adds `n` to this frame's count of `name` (ticks run, draw calls).
pub fn count(name: &'static str, n: f64) {
    if on() {
        PROFILER.with(|p| {
            if let Some(p) = p.borrow_mut().as_mut() {
                *p.counts.entry(name).or_default() += n;
            }
        });
    }
}

/// Notes `ms` for `name`, measured elsewhere and maybe for an earlier frame:
/// the GPU's passes.
pub fn sample(name: &str, ms: f64) {
    if on() {
        PROFILER.with(|p| {
            if let Some(p) = p.borrow_mut().as_mut()
                && p.frame >= p.from
            {
                match p.samples.get_mut(name) {
                    Some(all) => all.push(ms),
                    None => {
                        p.samples.insert(name.to_owned(), vec![ms]);
                    }
                }
            }
        });
    }
}

/// Ends one frame and starts the next. Call it outside every scope.
pub fn frame() {
    if !on() {
        return;
    }
    PROFILER.with(|p| {
        let mut p = p.borrow_mut();
        let Some(p) = p.as_mut() else { return };
        let now = Instant::now();
        let took = ms(now - p.frame);
        let spent = std::mem::take(&mut p.now);
        let counts = std::mem::take(&mut p.counts);
        // The frame before `from` may hold loading too.
        if p.frame >= p.from {
            let covered: f64 = spent.values().map(|s| ms(s.own)).sum();
            p.frames.push(took);
            p.owns.entry("outside").or_default().push((took - covered).max(0.0));
            p.totals.entry("outside").or_default().push((took - covered).max(0.0));
            for (name, s) in spent {
                p.totals.entry(name).or_default().push(ms(s.total));
                p.owns.entry(name).or_default().push(ms(s.own));
                *p.calls.entry(name).or_default() += u64::from(s.calls);
            }
            for (name, n) in counts {
                p.counted.entry(name).or_default().push(n);
            }
        }
        p.frame = now;
    });
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// The value `q` (0 to 1) of the way through `all`, sorted.
fn at(sorted: &[f64], q: f64) -> f64 {
    sorted.get(((sorted.len().max(1) - 1) as f64 * q).round() as usize).copied().unwrap_or(0.0)
}

/// Everything measured, as JSON; stops measuring. `None` if nothing was.
///
/// A scope's `mean_ms` is over every frame, so `self_ms` adds up to the
/// frame's mean; `p95_ms` is over the frames it ran in.
pub fn finish() -> Option<String> {
    ON.store(false, Ordering::Relaxed);
    let p = PROFILER.with(|p| p.borrow_mut().take())?;
    if p.frames.is_empty() {
        return None;
    }
    let n = p.frames.len() as f64;
    let mut frames = p.frames.clone();
    frames.sort_by(f64::total_cmp);
    let mean = p.frames.iter().sum::<f64>() / n;
    let mut out = format!(
        "{{\n  \"frames\": {},\n  \"fps\": {:.1},\n  \"frame_ms\": {{\"mean\": {mean:.3}, \
         \"median\": {:.3}, \"p95\": {:.3}, \"p99\": {:.3}, \"max\": {:.3}}},\n",
        p.frames.len(),
        1000.0 / mean,
        at(&frames, 0.5),
        at(&frames, 0.95),
        at(&frames, 0.99),
        at(&frames, 1.0),
    );
    out += "  \"counts\": {";
    let counted: Vec<String> = p
        .counted
        .iter()
        .map(|(name, all)| {
            let most = all.iter().copied().fold(0.0, f64::max);
            format!(
                "\"{name}\": {{\"mean\": {:.3}, \"max\": {most:.0}}}",
                all.iter().sum::<f64>() / n
            )
        })
        .collect();
    out += &counted.join(", ");
    out += "},\n  \"cpu\": [\n";
    let mut rows: Vec<(f64, String)> = p
        .totals
        .iter()
        .map(|(name, totals)| {
            let own = p.owns.get(name).map_or(0.0, |o| o.iter().sum::<f64>() / n);
            let mut sorted = totals.clone();
            sorted.sort_by(f64::total_cmp);
            let calls = p.calls.get(name).copied().unwrap_or(0) as f64 / n;
            let row = format!(
                "    {{\"name\": \"{name}\", \"mean_ms\": {:.3}, \"self_ms\": {own:.3}, \
                 \"p95_ms\": {:.3}, \"calls\": {calls:.2}}}",
                totals.iter().sum::<f64>() / n,
                at(&sorted, 0.95),
            );
            (own, row)
        })
        .collect();
    rows.sort_by(|a, b| b.0.total_cmp(&a.0));
    out += &rows.into_iter().map(|r| r.1).collect::<Vec<_>>().join(",\n");
    out += "\n  ],\n  \"gpu\": [\n";
    let mut rows: Vec<(f64, String)> = p
        .samples
        .iter()
        .map(|(name, all)| {
            let mean = all.iter().sum::<f64>() / all.len() as f64;
            let mut sorted = all.clone();
            sorted.sort_by(f64::total_cmp);
            let row = format!(
                "    {{\"name\": \"{name}\", \"mean_ms\": {mean:.3}, \"p95_ms\": {:.3}}}",
                at(&sorted, 0.95)
            );
            (mean, row)
        })
        .collect();
    rows.sort_by(|a, b| b.0.total_cmp(&a.0));
    out += &rows.into_iter().map(|r| r.1).collect::<Vec<_>>().join(",\n");
    out += "\n  ]\n}\n";
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    // One test: what's measured is per thread, but on or off is shared.
    #[test]
    fn scopes_nest_and_self_times_add_up() {
        drop(scope("ignored while off"));
        assert!(finish().is_none());
        start(Duration::ZERO);
        for _ in 0..3 {
            {
                let _outer = scope("outer");
                std::thread::sleep(Duration::from_millis(2));
                let _inner = scope("inner");
                std::thread::sleep(Duration::from_millis(4));
            }
            count("ticks", 2.0);
            sample("gpu pass", 1.5);
            frame();
        }
        let (frames, own, totals) = PROFILER.with(|p| {
            let p = p.borrow();
            let p = p.as_ref().unwrap();
            (p.frames.clone(), p.owns.clone(), p.totals.clone())
        });
        assert_eq!(frames.len(), 3);
        for (i, frame) in frames.iter().enumerate() {
            let sum: f64 = own.values().map(|v| v[i]).sum();
            assert!((sum - frame).abs() < 0.01, "{sum} of {frame}");
            assert!(totals["outer"][i] >= totals["inner"][i]);
            assert!((own["outer"][i] - (totals["outer"][i] - totals["inner"][i])).abs() < 1e-6);
        }
        let report = finish().unwrap();
        assert!(report.contains("\"ticks\": {\"mean\": 2.000, \"max\": 2}"), "{report}");
        assert!(report.contains("\"gpu pass\", \"mean_ms\": 1.500"), "{report}");
        assert!(!on());
    }
}
