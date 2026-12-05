//! The host's side of UI input: which element the cursor is over, at the
//! host's own window size, turned into the input frame's [`Pointer`]. This
//! is presentation code (floats are fine): only the [`Pointer`] it makes
//! reaches the simulation, so replays and peers see the same clicks
//! whatever size their windows are.

use reign::core::{Fx, Pointer};
use reign::render::{VIEW_HEIGHT, VIEW_WIDTH, integer_viewport};
use reign::scene::{ObjectId, Scene};

use super::layout::{Cells, Element, UiLayout, catches_pointer, layout};
use super::selectable_at;

/// What the host remembers between frames: the selectable the pointer
/// went down on, which keeps the pointer while the button is held (a
/// slider being dragged off its end).
#[derive(Clone, Debug, Default)]
pub struct PointerHost {
    capture: Option<ObjectId>,
}

impl PointerHost {
    /// The pointer for this tick: `cursor` is in screen pixels (of a
    /// screen `screen` big), `None` when it's outside; `down` is whether
    /// the main button is held.
    pub fn pointer(
        &mut self,
        scene: &Scene,
        screen: (u32, u32),
        cursor: Option<(f32, f32)>,
        down: bool,
        cells: Cells,
    ) -> Pointer {
        if scene.iter::<super::Canvas>().next().is_none() {
            self.capture = None;
            return Pointer::default();
        }
        let layout = layout(scene, screen_fx(screen), cells);
        let hit = cursor.and_then(|at| hit(scene, &layout, screen, at));
        if !down {
            self.capture = None;
        } else if self.capture.is_none() {
            self.capture = hit.and_then(|h| selectable_at(scene, h));
        }
        // While held, the pointer stays with what it pressed.
        let target = self.capture.filter(|c| scene.contains(*c)).or(hit);
        let Some(target) = target else { return Pointer { down, ..Pointer::default() } };
        let at = match (cursor, layout.get(target)) {
            (Some(c), Some(e)) => fraction_in(e, screen, scene, c),
            _ => [0, 0],
        };
        Pointer::over(target.index, at, down)
    }
}

/// The screen's size in fixed point.
pub fn screen_fx(screen: (u32, u32)) -> (Fx, Fx) {
    (Fx::from_px(screen.0 as i32), Fx::from_px(screen.1 as i32))
}

/// The element the pointer at `at` (screen pixels) hits: the topmost that
/// catches the pointer, overlay canvases before world ones, given as the
/// button, toggle or slider it belongs to when there is one.
pub fn hit(
    scene: &Scene,
    layout: &UiLayout,
    screen: (u32, u32),
    at: (f32, f32),
) -> Option<ObjectId> {
    let world_at = screen_to_world(scene, screen, at);
    let inside = |e: &Element, (x, y): (f32, f32)| {
        let [rx, ry, rw, rh] = e.rect.to_f32();
        (rx..rx + rw).contains(&x) && (ry..ry + rh).contains(&y)
    };
    let topmost = |world: bool| {
        layout.elements.iter().rev().filter(|e| e.world == world).find(|e| {
            let p = if world { world_at } else { Some(at) };
            p.is_some_and(|p| inside(e, p)) && catches_pointer(scene, e.id)
        })
    };
    let found = topmost(false).or_else(|| topmost(true))?.id;
    Some(selectable_at(scene, found).unwrap_or(found))
}

/// Where the screen pixel `at` is in the world, through the game's camera
/// and its letterboxed view.
pub fn screen_to_world(
    scene: &Scene,
    screen: (u32, u32),
    (x, y): (f32, f32),
) -> Option<(f32, f32)> {
    let (vx, vy, vw, vh) = integer_viewport(screen.0.max(1), screen.1.max(1));
    let (u, v) = ((x - vx as f32) / vw as f32, (y - vy as f32) / vh as f32);
    if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
        return None;
    }
    let ((ox, oy), zoom) = crate::view::camera_view(scene);
    Some((ox + u * VIEW_WIDTH as f32 / zoom, oy + v * VIEW_HEIGHT as f32 / zoom))
}

/// How far into `e` the screen pixel `at` is, in [`Pointer::SPAN`]ths,
/// clamped to its edges.
fn fraction_in(e: &Element, screen: (u32, u32), scene: &Scene, at: (f32, f32)) -> [u16; 2] {
    let p = if e.world { screen_to_world(scene, screen, at) } else { Some(at) };
    let Some((x, y)) = p else { return [0, 0] };
    let [rx, ry, rw, rh] = e.rect.to_f32();
    let f = |v: f32, lo: f32, len: f32| {
        let t = if len > 0.0 { (v - lo) / len } else { 0.0 };
        (t.clamp(0.0, 1.0) * f32::from(Pointer::SPAN)).round() as u16
    };
    [f(x, rx, rw), f(y, ry, rh)]
}
