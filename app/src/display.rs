//! Display requests a game's scripts can make: window mode, resolution,
//! vsync and a frame cap, for an options menu.
//!
//! Scripts never hold the window, so these only note what's wanted, process
//! wide (like [`crate::input::set_player_bindings`]); the game's own window
//! (the player loop, an exported game) applies the latest of each between
//! frames. In the editor, `--simulate` and other headless runs nothing reads
//! them, so they do nothing there. None of it is the world's state: rollback,
//! replays and other machines never see it.
//!
//! The player reports back what the window is ([`window_mode`]) and what its
//! monitor offers ([`resolutions`], [`desktop_size`]); with no game window
//! those are empty.

use std::sync::Mutex;

/// How the game's window fills the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum WindowMode {
    /// A window with a frame, at the requested resolution.
    #[default]
    Windowed,
    /// A borderless window covering the monitor, at the desktop's resolution.
    Borderless,
    /// Exclusive fullscreen: the monitor switches to the requested
    /// resolution (falls back to borderless if it has no such mode).
    Exclusive,
}

/// What's been asked for since the window last looked. `None` is no change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Requests {
    pub mode: Option<WindowMode>,
    /// Inner size in physical pixels, for windowed and exclusive.
    pub size: Option<(u32, u32)>,
    pub vsync: Option<bool>,
    /// Frames per second; 0 is uncapped.
    pub frame_cap: Option<u32>,
}

impl Requests {
    pub fn is_empty(&self) -> bool {
        *self == Requests::default()
    }
}

/// What the game's window reported last.
#[derive(Clone, Debug, Default)]
struct Reported {
    mode: Option<WindowMode>,
    desktop: Option<(u32, u32)>,
    resolutions: Vec<(u32, u32)>,
}

static PENDING: Mutex<Requests> =
    Mutex::new(Requests { mode: None, size: None, vsync: None, frame_cap: None });
static REPORTED: Mutex<Reported> =
    Mutex::new(Reported { mode: None, desktop: None, resolutions: Vec::new() });

fn pending() -> std::sync::MutexGuard<'static, Requests> {
    PENDING.lock().unwrap_or_else(|e| e.into_inner())
}

fn reported() -> std::sync::MutexGuard<'static, Reported> {
    REPORTED.lock().unwrap_or_else(|e| e.into_inner())
}

/// Asks for a window mode.
pub fn set_window_mode(mode: WindowMode) {
    pending().mode = Some(mode);
}

/// Asks for a resolution: the window's inner size when windowed, the
/// monitor's mode in exclusive fullscreen. Borderless keeps the desktop's.
/// Zero sizes are ignored.
pub fn set_resolution(width: u32, height: u32) {
    if width > 0 && height > 0 {
        pending().size = Some((width, height));
    }
}

/// Asks for vsync on or off.
pub fn set_vsync(on: bool) {
    pending().vsync = Some(on);
}

/// Asks for a frame cap in frames per second; 0 is uncapped.
pub fn set_frame_cap(fps: u32) {
    pending().frame_cap = Some(fps);
}

/// Takes everything asked for since the last call: what a window applies.
/// Each field holds the latest request of its kind.
pub fn take_requests() -> Requests {
    std::mem::take(&mut *pending())
}

/// Whether something is waiting to be applied.
pub fn has_requests() -> bool {
    !pending().is_empty()
}

/// The game window's mode, or `None` with no game window (the editor,
/// `--simulate`).
pub fn window_mode() -> Option<WindowMode> {
    reported().mode
}

/// The monitor's desktop resolution, with a game window.
pub fn desktop_size() -> Option<(u32, u32)> {
    reported().desktop
}

/// The resolutions the game window's monitor offers, largest first, each
/// once. Empty with no game window.
pub fn resolutions() -> Vec<(u32, u32)> {
    reported().resolutions.clone()
}

/// For the window that applies requests: what it is now.
pub fn report_mode(mode: WindowMode) {
    reported().mode = Some(mode);
}

/// For the window that applies requests: its monitor's desktop size and
/// every video mode's size (in any order, repeats allowed).
pub fn report_monitor(desktop: (u32, u32), modes: impl IntoIterator<Item = (u32, u32)>) {
    let mut r = reported();
    r.desktop = Some(desktop);
    r.resolutions = distinct_sizes(modes);
}

/// Sizes each once, largest (by area, then width) first.
pub fn distinct_sizes(sizes: impl IntoIterator<Item = (u32, u32)>) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = sizes.into_iter().filter(|&(w, h)| w > 0 && h > 0).collect();
    out.sort_by(|a, b| {
        let area = |s: &(u32, u32)| u64::from(s.0) * u64::from(s.1);
        area(b).cmp(&area(a)).then(b.0.cmp(&a.0))
    });
    out.dedup();
    out
}

/// Which of a monitor's video modes to use for exclusive fullscreen at
/// `size`: one of that size with the highest refresh rate, then bit depth.
/// `modes` are (size, refresh rate in millihertz, bit depth); the answer is
/// an index into it.
pub fn pick_mode(modes: &[((u32, u32), u32, u16)], size: (u32, u32)) -> Option<usize> {
    modes
        .iter()
        .enumerate()
        .filter(|(_, m)| m.0 == size)
        .max_by_key(|(_, m)| (m.1, m.2))
        .map(|(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;

    // The statics are shared by every test in the process: one test owns them.
    #[test]
    fn requests_keep_the_latest_of_each_and_are_taken_once() {
        let _ = take_requests();
        assert!(!has_requests());
        set_window_mode(WindowMode::Borderless);
        set_window_mode(WindowMode::Exclusive);
        set_resolution(1280, 720);
        set_resolution(0, 720);
        set_resolution(1920, 1080);
        set_vsync(false);
        set_frame_cap(144);
        set_frame_cap(0);
        assert!(has_requests());
        let r = take_requests();
        assert_eq!(r.mode, Some(WindowMode::Exclusive));
        assert_eq!(r.size, Some((1920, 1080)));
        assert_eq!(r.vsync, Some(false));
        assert_eq!(r.frame_cap, Some(0));
        assert!(take_requests().is_empty());
        set_vsync(true);
        assert_eq!(take_requests(), Requests { vsync: Some(true), ..Requests::default() });

        assert_eq!(window_mode(), None);
        report_mode(WindowMode::Windowed);
        report_monitor((1920, 1080), [(1280, 720), (1920, 1080), (1280, 720), (1366, 768)]);
        assert_eq!(window_mode(), Some(WindowMode::Windowed));
        assert_eq!(desktop_size(), Some((1920, 1080)));
        assert_eq!(resolutions(), vec![(1920, 1080), (1366, 768), (1280, 720)]);
    }

    #[test]
    fn sizes_are_listed_largest_first_once() {
        let s = distinct_sizes([
            (800, 600),
            (0, 10),
            (1024, 768),
            (800, 600),
            (1280, 600),
            (1200, 640),
        ]);
        assert_eq!(s, vec![(1024, 768), (1280, 600), (1200, 640), (800, 600)]);
    }

    #[test]
    fn exclusive_takes_the_fastest_mode_of_the_size() {
        let modes = [
            ((1920, 1080), 60_000, 32),
            ((1920, 1080), 144_000, 24),
            ((1920, 1080), 144_000, 32),
            ((1280, 720), 240_000, 32),
        ];
        assert_eq!(pick_mode(&modes, (1920, 1080)), Some(2));
        assert_eq!(pick_mode(&modes, (1280, 720)), Some(3));
        assert_eq!(pick_mode(&modes, (1366, 768)), None);
    }
}
