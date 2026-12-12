//! The 2D physics broad phase: a grid of square cells that tells a moving
//! body which colliders it could possibly meet this tick, so the narrow
//! phase tests those instead of every collider in the scene.
//!
//! It only ever leaves out colliders that can't be reached, so a tick
//! ends exactly as it would testing everything (the tests check this).
//! Each collider goes in every cell that its box covers, grown by how far
//! its body could move this tick; a body asks for the cells its own boxes
//! cover, grown the same way. Lists come back sorted by collider, so the
//! order never depends on the grid.

use std::collections::BTreeMap;

use reign::core::{Fx, TICK_HZ};

use super::{BodyType, Rect, Rigidbody};

/// A cell's width and height in world pixels.
const CELL: i32 = 64;
/// A box covering more cells than this isn't put in cells: it's in every
/// answer instead (a long floor, say). A question covering more cells than
/// this gets every collider back.
const MAX_CELLS: i64 = 256;

/// Colliders by the cells they could reach this tick.
pub(super) struct Broad {
    cells: BTreeMap<(i32, i32), Vec<usize>>,
    /// Colliders too big for cells, in every answer.
    big: Vec<usize>,
    count: usize,
}

impl Broad {
    /// Files each of `boxes` (a collider's box, already grown by how far
    /// it can move) by its index.
    pub(super) fn new(boxes: impl IntoIterator<Item = Rect>) -> Broad {
        let mut broad = Broad { cells: BTreeMap::new(), big: Vec::new(), count: 0 };
        for (i, r) in boxes.into_iter().enumerate() {
            broad.count = i + 1;
            match span(r) {
                Some((x0, y0, x1, y1)) => {
                    for cy in y0..=y1 {
                        for cx in x0..=x1 {
                            broad.cells.entry((cx, cy)).or_default().push(i);
                        }
                    }
                }
                None => broad.big.push(i),
            }
        }
        broad
    }

    /// Every collider that could overlap `r`, in index order, maybe with
    /// some that can't.
    pub(super) fn near(&self, r: Rect) -> Vec<usize> {
        let Some((x0, y0, x1, y1)) = span(r) else {
            return (0..self.count).collect();
        };
        let mut out = self.big.clone();
        for cy in y0..=y1 {
            for (_, list) in self.cells.range((x0, cy)..=(x1, cy)) {
                out.extend_from_slice(list);
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }
}

/// The first and last cells a box covers, or `None` if that's too many.
fn span(r: Rect) -> Option<(i32, i32, i32, i32)> {
    let (x0, y0) = (r.x.div_euclid(CELL), r.y.div_euclid(CELL));
    let x1 = r.x.saturating_add(r.w.max(0)).div_euclid(CELL);
    let y1 = r.y.saturating_add(r.h.max(0)).div_euclid(CELL);
    let cells = (x1 as i64 - x0 as i64 + 1) * (y1 as i64 - y0 as i64 + 1);
    (cells <= MAX_CELLS).then_some((x0, y0, x1, y1))
}

/// `r` grown by `by` pixels on every side.
pub(super) fn grown(r: Rect, by: i32) -> Rect {
    if by == 0 {
        return r;
    }
    let by2 = by.saturating_mul(2);
    Rect {
        x: r.x.saturating_sub(by),
        y: r.y.saturating_sub(by),
        w: r.w.saturating_add(by2),
        h: r.h.saturating_add(by2),
    }
}

/// How many pixels `body`'s colliders could end up from where they start
/// this tick, in any direction, with room to spare for the one-pixel
/// probes past that.
///
/// A dynamic body moves at most its speed (plus this tick's gravity) in
/// whole pixels on each axis, and each of those pixels can take it up to
/// two more aside: climbing a slope, keeping to one on the way down, or
/// rolling off a curve.
pub(super) fn reach(body: &Rigidbody, gravity: i32) -> i32 {
    let hz = TICK_HZ as i32;
    let pixels = |v: Fx| (v.abs() / hz).round_px().saturating_add(2);
    match body.body_type {
        BodyType::Static => 0,
        BodyType::Kinematic => pixels(body.velocity.x).saturating_add(pixels(body.velocity.y)),
        BodyType::Dynamic => {
            let fall = (Fx::from_px(gravity) * body.gravity_scale).abs();
            let steps =
                pixels(body.velocity.x).saturating_add(pixels(body.velocity.y.abs() + fall));
            steps.saturating_mul(3).saturating_add(4)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn finds_what_shares_a_cell_and_skips_what_is_far() {
        let broad = Broad::new([
            rect(0, 0, 16, 16),
            rect(1000, 0, 16, 16),
            rect(140, 140, 30, 30),
            rect(-100_000, 500, 200_000, 16),
        ]);
        let near = broad.near(rect(10, 10, 8, 8));
        assert_eq!(near, vec![0, 3], "the far box is left out, the huge floor kept");
        assert_eq!(broad.near(rect(130, 130, 4, 4)), vec![2, 3]);
        assert_eq!(broad.near(rect(-50_000, 0, 100_000, 8)), vec![0, 1, 2, 3]);
    }

    #[test]
    fn faster_bodies_reach_further() {
        let still = Rigidbody { gravity_scale: Fx::ZERO, ..Rigidbody::default() };
        let mut fast = still.clone();
        fast.velocity.x = Fx::from_px(1200);
        assert!(reach(&fast, 640) > reach(&still, 640) + 25);
        let fixed = Rigidbody { body_type: BodyType::Static, ..fast.clone() };
        assert_eq!(reach(&fixed, 640), 0);
    }
}
