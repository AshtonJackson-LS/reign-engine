//! The Game tab's own rules: the window shape it shows the game in, how
//! big a frame that takes, when the game gets the input, and the options
//! on the tab's strip. Pure, so they can be tested without a window.
//!
//! The Scene tab always looks through the editor's camera, the Game tab
//! always through the game's. Both are drawn by the one renderer into
//! frames of their own (see `Session::draw_views` in `shell.rs`).

use reign_render::{VIEW_HEIGHT, VIEW_WIDTH, integer_viewport};

/// The window shape the Game tab shows the game in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Aspect {
    /// The game's view as big as the tab allows, at a whole-number scale
    /// (or filling it, with the toolbar's Fill).
    #[default]
    Free,
    /// The game's window from Project Settings, one pixel per pixel where
    /// it fits, letterboxed by the game as the exported game would be.
    Window,
    /// A 16:9 window as big as the tab allows, letterboxed by the game.
    Wide,
    /// A 4:3 window as big as the tab allows, letterboxed by the game.
    Standard,
    /// A 21:9 ultrawide window (2560x1080, 3440x1440) as big as the tab
    /// allows, pillarboxed by the game.
    Ultrawide,
    /// A 32:9 super-ultrawide window (5120x1440) as big as the tab allows,
    /// pillarboxed by the game.
    SuperUltrawide,
}

/// The aspects in the strip's menu.
pub(crate) const ASPECTS: [Aspect; 6] = [
    Aspect::Free,
    Aspect::Window,
    Aspect::Wide,
    Aspect::Standard,
    Aspect::Ultrawide,
    Aspect::SuperUltrawide,
];

impl Aspect {
    /// The menu's name for it, given the project's window size.
    pub(crate) fn label(self, window: Option<(u32, u32)>) -> String {
        match (self, window) {
            (Aspect::Free, _) => "Free Aspect".into(),
            (Aspect::Window, Some((w, h))) => format!("Game window ({w}×{h})"),
            (Aspect::Window, None) => "Game window".into(),
            (Aspect::Wide, _) => "16:9".into(),
            (Aspect::Standard, _) => "4:3".into(),
            (Aspect::Ultrawide, _) => "21:9".into(),
            (Aspect::SuperUltrawide, _) => "32:9".into(),
        }
    }
}

/// What the Game tab's strip sets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Options {
    pub aspect: Aspect,
    /// How far the image is magnified about its centre: 1 shows it whole.
    pub zoom: f32,
    /// Play fills the editor with the Game tab until Stop.
    pub maximize_on_play: bool,
    /// Frames a second, the tick and the object count over the image.
    pub stats: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options { aspect: Aspect::Free, zoom: 1.0, maximize_on_play: false, stats: false }
    }
}

/// The most the Scale slider magnifies.
pub(crate) const MAX_ZOOM: f32 = 4.0;

/// The frame to render for a Game tab of `space` physical pixels showing
/// `aspect` (`window` is the project's window size), and whether it is
/// sampled smoothly because it's shown at another size. Free goes by
/// `whole_scale` (the editor's whole-number or Fill rule); the others
/// make a frame the shape of a window, which the renderer letterboxes the
/// game into exactly as the exported game letterboxes its window.
pub(crate) fn frame_size(
    aspect: Aspect,
    space: (u32, u32),
    window: Option<(u32, u32)>,
    whole_scale: impl Fn((u32, u32)) -> (u32, bool),
) -> ((u32, u32), bool) {
    let space = (space.0.max(1), space.1.max(1));
    match (aspect, window) {
        (Aspect::Window, Some((w, h))) => {
            let size = (w.max(1), h.max(1));
            (size, size.0 > space.0 || size.1 > space.1)
        }
        (Aspect::Wide, _) => (fit(space, 16, 9), false),
        (Aspect::Standard, _) => (fit(space, 4, 3), false),
        (Aspect::Ultrawide, _) => (fit(space, 21, 9), false),
        (Aspect::SuperUltrawide, _) => (fit(space, 32, 9), false),
        (Aspect::Free | Aspect::Window, _) => {
            let (scale, smooth) = whole_scale(space);
            ((VIEW_WIDTH * scale, VIEW_HEIGHT * scale), smooth)
        }
    }
}

/// The biggest `a`:`b` box inside `space`.
fn fit(space: (u32, u32), a: u32, b: u32) -> (u32, u32) {
    let w = space.0.min(space.1 * a / b).max(1);
    (w, (w * b / a).max(1))
}

/// Where the game's 16:9 view lies inside a frame of `size` pixels, as
/// fractions of the frame: x, y, width, height. The renderer letterboxes
/// the view this way, so the game's mouse goes by it.
pub(crate) fn view_in_frame(size: (u32, u32)) -> [f32; 4] {
    let (x, y, w, h) = integer_viewport(size.0.max(1), size.1.max(1));
    let (fw, fh) = (size.0.max(1) as f32, size.1.max(1) as f32);
    [x as f32 / fw, y as f32 / fh, w as f32 / fw, h as f32 / fh]
}

/// Whether the game gets keys, the mouse and pads: only while it plays,
/// only when the Game tab is focused (clicked last) or hovered, and never
/// while the pointer is over the Scene tab, whose camera keys are the
/// editor's.
pub(crate) fn game_gets_input(
    playing: bool,
    game_focused: bool,
    over_game: bool,
    over_scene: bool,
) -> bool {
    playing && !over_scene && (game_focused || over_game)
}

/// Frames a second, smoothed so the number can be read.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FrameRate {
    seconds: f32,
}

impl FrameRate {
    pub(crate) fn add(&mut self, dt: f32) {
        if dt <= 0.0 {
            return;
        }
        self.seconds =
            if self.seconds == 0.0 { dt } else { self.seconds + (dt - self.seconds) * 0.05 };
    }

    pub(crate) fn fps(&self) -> f32 {
        if self.seconds > 0.0 { 1.0 / self.seconds } else { 0.0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whole(space: (u32, u32)) -> (u32, bool) {
        (reign_render::view_scale(space.0, space.1), false)
    }

    #[test]
    fn free_is_the_view_at_a_whole_scale() {
        assert_eq!(frame_size(Aspect::Free, (1400, 900), None, whole), ((1280, 720), false));
        // Without a window size, the Game window choice falls back to it.
        assert_eq!(frame_size(Aspect::Window, (1400, 900), None, whole), ((1280, 720), false));
    }

    #[test]
    fn the_game_window_is_shown_one_to_one_where_it_fits() {
        let window = Some((1280, 720));
        assert_eq!(frame_size(Aspect::Window, (1400, 900), window, whole), ((1280, 720), false));
        // Too big for the tab: the same frame, shrunk smoothly.
        assert_eq!(frame_size(Aspect::Window, (1000, 900), window, whole), ((1280, 720), true));
    }

    #[test]
    fn fixed_aspects_fill_the_tab_in_that_shape() {
        assert_eq!(frame_size(Aspect::Wide, (1400, 900), None, whole), ((1400, 787), false));
        assert_eq!(frame_size(Aspect::Wide, (1000, 300), None, whole), ((533, 299), false));
        assert_eq!(frame_size(Aspect::Standard, (1400, 900), None, whole), ((1200, 900), false));
        assert_eq!(frame_size(Aspect::Standard, (800, 900), None, whole), ((800, 600), false));
        assert_eq!(frame_size(Aspect::Standard, (0, 0), None, whole), ((1, 1), false));
    }

    #[test]
    fn the_view_is_letterboxed_inside_a_window_shaped_frame() {
        // 4:3 at 1280x960: the 1280x720 view with bars above and below.
        let [x, y, w, h] = view_in_frame((1280, 960));
        assert_eq!((x, w), (0.0, 1.0));
        assert_eq!((y, h), (120.0 / 960.0, 720.0 / 960.0));
        assert_eq!(view_in_frame((1920, 1080)), [0.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn ultrawide_frames_pillarbox_the_view() {
        // 21:9 and 32:9 frames, as big as a 1800x900 tab allows.
        let frame = |a| frame_size(a, (1800, 900), None, whole).0;
        assert_eq!(frame(Aspect::Ultrawide), (1800, 771));
        assert_eq!(frame(Aspect::SuperUltrawide), (1800, 506));
        // The view sits in the middle third (21:9) or half (32:9), full
        // height, as the game's window shows it.
        let [x, y, w, h] = view_in_frame((3440, 1440));
        assert_eq!((y, h), (0.0, 1.0));
        assert_eq!((x, w), (440.0 / 3440.0, 2560.0 / 3440.0));
        assert_eq!(view_in_frame((5120, 1440)), [0.25, 0.0, 0.5, 1.0]);
    }

    #[test]
    fn the_game_gets_input_only_from_the_game_tab() {
        // Stopped or paused: never.
        assert!(!game_gets_input(false, true, true, false));
        // Playing: focused or hovered.
        assert!(game_gets_input(true, true, false, false));
        assert!(game_gets_input(true, false, true, false));
        assert!(!game_gets_input(true, false, false, false));
        // Never while the pointer is in the Scene tab, focused or not.
        assert!(!game_gets_input(true, true, false, true));
    }

    #[test]
    fn frame_rate_settles() {
        let mut rate = FrameRate::default();
        assert_eq!(rate.fps(), 0.0);
        for _ in 0..400 {
            rate.add(1.0 / 60.0);
        }
        assert!((rate.fps() - 60.0).abs() < 0.5);
    }
}
