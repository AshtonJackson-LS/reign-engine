//! UI layout as plain, deterministic maths: where things go on a screen of
//! any size, in fixed point, so a game's simulation (menu navigation, what
//! a click hit) and its drawing agree exactly.
//!
//! - [`Rect`] is a rectangle, y down.
//! - [`Anchors`] places a rectangle inside its parent as Unity's
//!   RectTransform does: anchors, pivot, position and size.
//! - [`scale_with_screen`] is a canvas's scale for a screen size, from a
//!   reference resolution; [`scale_with_screen_fit`] also keeps the whole
//!   reference on screens of another shape, such as ultrawides.
//! - [`row`], [`column`] and [`grid`] place children as layout groups do.
//! - [`nearest`] picks what keyboard or pad navigation moves to.
//! - [`nine_slice`] cuts an image into the nine pieces that stretch a
//!   bordered panel to any size (drawing, so floats).
//!
//! The engine's Canvas components (`reign_engine::ui`) are built on these;
//! a game with its own loop can use them directly, with the input frame's
//! [`Pointer`](reign_core::Pointer) carrying what the mouse is over.

use reign_core::{Fx, FxVec2};

/// A rectangle: its top-left corner, width and height.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rect {
    pub x: Fx,
    pub y: Fx,
    pub w: Fx,
    pub h: Fx,
}

impl Rect {
    pub fn new(x: Fx, y: Fx, w: Fx, h: Fx) -> Self {
        Rect { x, y, w, h }
    }

    /// From whole pixels.
    pub fn px(x: i32, y: i32, w: i32, h: i32) -> Self {
        Rect::new(Fx::from_px(x), Fx::from_px(y), Fx::from_px(w), Fx::from_px(h))
    }

    /// A screen (or any area) `w` by `h` from the origin.
    pub fn screen(w: Fx, h: Fx) -> Self {
        Rect::new(Fx::ZERO, Fx::ZERO, w, h)
    }

    pub fn right(self) -> Fx {
        self.x + self.w
    }

    pub fn bottom(self) -> Fx {
        self.y + self.h
    }

    pub fn centre(self) -> FxVec2 {
        FxVec2::new(self.x + self.w / 2, self.y + self.h / 2)
    }

    /// Scaled by `s` from the origin.
    pub fn scaled(self, s: Fx) -> Self {
        Rect::new(self.x * s, self.y * s, self.w * s, self.h * s)
    }

    /// Moved by `d`.
    pub fn shifted(self, d: FxVec2) -> Self {
        Rect::new(self.x + d.x, self.y + d.y, self.w, self.h)
    }

    /// Smaller by `left`, `top`, `right` and `bottom` (never below zero).
    pub fn inset(self, left: Fx, top: Fx, right: Fx, bottom: Fx) -> Self {
        Rect::new(
            self.x + left,
            self.y + top,
            (self.w - left - right).max(Fx::ZERO),
            (self.h - top - bottom).max(Fx::ZERO),
        )
    }

    /// The same inset on every side; negative grows it.
    pub fn inset_all(self, by: Fx) -> Self {
        Rect::new(self.x + by, self.y + by, self.w - by * 2, self.h - by * 2)
    }

    /// Whether `p` is inside: the left and top edges are, the right and
    /// bottom ones aren't, so neighbours never both claim a point.
    pub fn contains(self, p: FxVec2) -> bool {
        p.x >= self.x && p.x < self.right() && p.y >= self.y && p.y < self.bottom()
    }

    /// How far across `p` is, in `span`ths of the width and height,
    /// clamped to the edges: what a [`Pointer`](reign_core::Pointer)
    /// carries as `at`.
    pub fn fraction_of(self, p: FxVec2, span: u16) -> [u16; 2] {
        let f = |v: Fx, lo: Fx, len: Fx| {
            if len <= Fx::ZERO {
                return 0;
            }
            let t = i64::from((v - lo).raw()) * i64::from(span) / i64::from(len.raw());
            t.clamp(0, i64::from(span)) as u16
        };
        [f(p.x, self.x, self.w), f(p.y, self.y, self.h)]
    }

    /// In floats, for drawing: x, y, w, h.
    pub fn to_f32(self) -> [f32; 4] {
        [self.x.to_f32(), self.y.to_f32(), self.w.to_f32(), self.h.to_f32()]
    }

    /// In floats with the edges rounded to whole pixels, so neighbours
    /// meet without gaps or overlaps.
    pub fn snapped_f32(self) -> [f32; 4] {
        let [x, y, w, h] = self.to_f32();
        let (x0, y0, x1, y1) = (x.round(), y.round(), (x + w).round(), (y + h).round());
        [x0, y0, x1 - x0, y1 - y0]
    }
}

/// Where a rectangle sits in its parent, as Unity's RectTransform: the
/// fractions are of the parent's size, y down, (0, 0) its top-left corner
/// and (1, 1) its bottom-right.
///
/// - `anchor_min` and `anchor_max` pin the corners to points of the
///   parent. Equal, the rectangle keeps its `size` wherever the parent
///   goes; apart, it stretches with the parent and `size` adds to (or,
///   negative, takes from) their span.
/// - `pivot` is the point of the rectangle that `position` places,
///   measured from the anchors' point at the pivot's fraction between them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Anchors {
    pub anchor_min: FxVec2,
    pub anchor_max: FxVec2,
    pub pivot: FxVec2,
    pub position: FxVec2,
    pub size: FxVec2,
}

impl Default for Anchors {
    /// Centred in the parent, 100 by 30.
    fn default() -> Self {
        Anchors::at(Align::Center, FxVec2::ZERO, FxVec2::from_px(100, 30))
    }
}

impl Anchors {
    /// Anchored and pivoted at the same point of the parent (a corner, an
    /// edge's middle or the centre), `offset` from it, `size` big: a
    /// button that stays in its corner on any screen.
    pub fn at(point: Align, offset: FxVec2, size: FxVec2) -> Self {
        let (fx, fy) = point.fractions();
        let p = FxVec2::new(fx, fy);
        Anchors { anchor_min: p, anchor_max: p, pivot: p, position: offset, size }
    }

    /// Stretched over the whole parent, `left`, `top`, `right` and
    /// `bottom` in from its edges.
    pub fn stretched(left: Fx, top: Fx, right: Fx, bottom: Fx) -> Self {
        let half = Fx::from_subpx(0, 128);
        Anchors {
            anchor_min: FxVec2::ZERO,
            anchor_max: FxVec2::new(Fx::ONE, Fx::ONE),
            pivot: FxVec2::new(half, half),
            position: FxVec2::new((left - right) / 2, (top - bottom) / 2),
            size: FxVec2::new(-(left + right), -(top + bottom)),
        }
    }

    /// Where these anchors put a rectangle in `area`.
    pub fn place(&self, area: Rect) -> Rect {
        let (a0, a1) = self.anchor_points(area);
        let w = (a1.x - a0.x + self.size.x).max(Fx::ZERO);
        let h = (a1.y - a0.y + self.size.y).max(Fx::ZERO);
        let px = a0.x + (a1.x - a0.x) * self.pivot.x + self.position.x;
        let py = a0.y + (a1.y - a0.y) * self.pivot.y + self.position.y;
        Rect::new(px - w * self.pivot.x, py - h * self.pivot.y, w, h)
    }

    /// The position and size that put a rectangle at `rect` in `area`,
    /// keeping the anchors and pivot: what an editor writes when something
    /// is dragged or resized. `place` of the result is `rect`.
    pub fn unplace(&self, area: Rect, rect: Rect) -> Anchors {
        let (a0, a1) = self.anchor_points(area);
        let size = FxVec2::new(rect.w - (a1.x - a0.x), rect.h - (a1.y - a0.y));
        let pivot_at = FxVec2::new(rect.x + rect.w * self.pivot.x, rect.y + rect.h * self.pivot.y);
        let reference =
            FxVec2::new(a0.x + (a1.x - a0.x) * self.pivot.x, a0.y + (a1.y - a0.y) * self.pivot.y);
        Anchors {
            position: FxVec2::new(pivot_at.x - reference.x, pivot_at.y - reference.y),
            size,
            ..*self
        }
    }

    fn anchor_points(&self, area: Rect) -> (FxVec2, FxVec2) {
        let at = |f: FxVec2| FxVec2::new(area.x + area.w * f.x, area.y + area.h * f.y);
        (at(self.anchor_min), at(self.anchor_max))
    }
}

/// Nine places in a rectangle: corners, edges' middles and the centre.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Align {
    TopLeft,
    Top,
    TopRight,
    Left,
    #[default]
    Center,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

impl Align {
    /// How far across and down it is: 0, 1/2 or 1 each.
    pub fn fractions(self) -> (Fx, Fx) {
        let half = Fx::from_subpx(0, 128);
        let x = match self {
            Align::TopLeft | Align::Left | Align::BottomLeft => Fx::ZERO,
            Align::Top | Align::Center | Align::Bottom => half,
            _ => Fx::ONE,
        };
        let y = match self {
            Align::TopLeft | Align::Top | Align::TopRight => Fx::ZERO,
            Align::Left | Align::Center | Align::Right => half,
            _ => Fx::ONE,
        };
        (x, y)
    }
}

/// Where a block `size` big sits in `area` by `align`.
pub fn aligned(area: Rect, size: FxVec2, align: Align) -> FxVec2 {
    let (fx, fy) = align.fractions();
    FxVec2::new(area.x + (area.w - size.x) * fx, area.y + (area.h - size.y) * fy)
}

/// `a / b` in fixed point; 0 when `b` is.
pub fn div(a: Fx, b: Fx) -> Fx {
    if b == Fx::ZERO {
        return Fx::ZERO;
    }
    let q = (i64::from(a.raw()) << Fx::FRAC_BITS) / i64::from(b.raw());
    Fx::from_raw(q.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32)
}

/// `n / d` in fixed point.
pub fn ratio(n: i32, d: i32) -> Fx {
    div(Fx::from_px(n), Fx::from_px(d.max(1)))
}

/// Screen pixels per canvas pixel for a canvas designed at `reference`
/// shown on a `screen`: the width's ratio and the height's mixed by
/// `match_height` percent (0 follows the width, 100 the height). With
/// `pixel_perfect`, scales of one or more round down to whole numbers so
/// pixel art stays crisp. Never below 1/16.
pub fn scale_with_screen(
    reference: [u16; 2],
    screen: (Fx, Fx),
    match_height: u8,
    pixel_perfect: bool,
) -> Fx {
    scale_with_screen_fit(reference, screen, match_height, false, pixel_perfect)
}

/// [`scale_with_screen`], and with `fit`, never so big that the whole
/// `reference` no longer fits on the screen: on a screen of another shape
/// (an ultrawide 21:9 or 32:9, a 4:3) the blend would otherwise push the
/// short side's edges off it, so a panel designed to fit the reference's
/// height runs off the top and bottom. On a screen of the reference's
/// shape it changes nothing.
pub fn scale_with_screen_fit(
    reference: [u16; 2],
    screen: (Fx, Fx),
    match_height: u8,
    fit: bool,
    pixel_perfect: bool,
) -> Fx {
    let [rw, rh] = reference.map(|v| Fx::from_px(i32::from(v.max(1))));
    let (sw, sh) = (div(screen.0, rw), div(screen.1, rh));
    let m = ratio(i32::from(match_height.min(100)), 100);
    let s = sw + (sh - sw) * m;
    let s = if fit { s.min(sw).min(sh) } else { s };
    let s = if pixel_perfect && s >= Fx::ONE { Fx::from_px(s.floor_px()) } else { s };
    s.max(Fx::from_subpx(0, 16))
}

/// How a [`row`] or [`column`] lays out its children.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Stack {
    /// Between neighbours.
    pub spacing: Fx,
    /// Where the children sit when they don't fill the area.
    pub align: Align,
    /// Children share the length equally instead of keeping their own.
    pub fill_along: bool,
    /// Children take the full breadth instead of their own.
    pub fill_across: bool,
}

/// Children side by side, left to right, in `area`: their wanted `sizes`
/// in, rectangles out.
pub fn row(area: Rect, sizes: &[FxVec2], stack: Stack) -> Vec<Rect> {
    let flip = |r: Rect| Rect::new(r.y, r.x, r.h, r.w);
    let flipped: Vec<FxVec2> = sizes.iter().map(|s| FxVec2::new(s.y, s.x)).collect();
    let align = match stack.align {
        Align::TopLeft => Align::TopLeft,
        Align::Top => Align::Left,
        Align::TopRight => Align::BottomLeft,
        Align::Left => Align::Top,
        Align::Center => Align::Center,
        Align::Right => Align::Bottom,
        Align::BottomLeft => Align::TopRight,
        Align::Bottom => Align::Right,
        Align::BottomRight => Align::BottomRight,
    };
    column(flip(area), &flipped, Stack { align, ..stack }).into_iter().map(flip).collect()
}

/// Children one under another, top to bottom, in `area`.
pub fn column(area: Rect, sizes: &[FxVec2], stack: Stack) -> Vec<Rect> {
    let n = sizes.len() as i32;
    let gaps = stack.spacing * (n - 1).max(0);
    let heights: Vec<Fx> = if stack.fill_along && n > 0 {
        vec![((area.h - gaps) / n).max(Fx::ZERO); sizes.len()]
    } else {
        sizes.iter().map(|s| s.y).collect()
    };
    let total = heights.iter().fold(Fx::ZERO, |a, &h| a + h) + gaps;
    let (fx, fy) = stack.align.fractions();
    let mut y = area.y + (area.h - total).max(Fx::ZERO) * fy;
    let mut out = Vec::with_capacity(sizes.len());
    for (h, s) in heights.iter().zip(sizes) {
        let w = if stack.fill_across { area.w } else { s.x };
        let x = area.x + (area.w - w).max(Fx::ZERO) * fx;
        out.push(Rect::new(x, y, w, *h));
        y = y + *h + stack.spacing;
    }
    out
}

/// `count` cells `cell` big, `spacing` apart, in rows of `columns` (0: as
/// many as fit), the block placed in `area` by `align`.
pub fn grid(
    area: Rect,
    count: usize,
    cell: FxVec2,
    spacing: FxVec2,
    columns: usize,
    align: Align,
) -> Vec<Rect> {
    let fit = ((area.w + spacing.x).raw() / (cell.x + spacing.x).raw().max(1)).max(1) as usize;
    let columns = if columns == 0 { fit } else { columns }.max(1);
    let used = columns.min(count.max(1)) as i32;
    let rows = count.div_ceil(columns) as i32;
    let width = cell.x * used + spacing.x * (used - 1);
    let height = cell.y * rows + spacing.y * (rows - 1).max(0);
    let (fx, fy) = align.fractions();
    let x0 = area.x + (area.w - width).max(Fx::ZERO) * fx;
    let y0 = area.y + (area.h - height).max(Fx::ZERO) * fy;
    (0..count)
        .map(|i| {
            let (c, r) = ((i % columns) as i32, (i / columns) as i32);
            Rect::new(x0 + (cell.x + spacing.x) * c, y0 + (cell.y + spacing.y) * r, cell.x, cell.y)
        })
        .collect()
}

/// A direction navigation moves in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

/// Which of `candidates` navigation in `dir` moves to from `from`: of
/// those whose centre lies that way, the nearest, distance straight along
/// counting once and off to the side twice. Candidates in line come first
/// (overlapping `from` across the direction: beside it for Left and Right,
/// above or below it for Up and Down), nearest first however far to the
/// side their centres are; then those within 45 degrees, so a wide box
/// above never beats the one beside. `None` when nothing lies that way;
/// ties go to the earlier.
pub fn nearest<K: Copy>(
    from: Rect,
    candidates: impl IntoIterator<Item = (K, Rect)>,
    dir: Dir,
) -> Option<K> {
    let c0 = from.centre();
    // (out of line, outside the cone, score): lower is better.
    let mut best: Option<((bool, bool, i64), K)> = None;
    for (key, rect) in candidates {
        let p = rect.centre();
        let (dx, dy) = (i64::from((p.x - c0.x).raw()), i64::from((p.y - c0.y).raw()));
        let (along, side) = match dir {
            Dir::Up => (-dy, dx.abs()),
            Dir::Down => (dy, dx.abs()),
            Dir::Left => (-dx, dy.abs()),
            Dir::Right => (dx, dy.abs()),
        };
        let in_line = match dir {
            Dir::Up | Dir::Down => rect.x < from.right() && from.x < rect.right(),
            Dir::Left | Dir::Right => rect.y < from.bottom() && from.y < rect.bottom(),
        };
        // In line, the nearest wins even off to the side: a tab over the
        // right end of a list goes down to its first row, not the first row
        // inside the cone.
        let rank = (!in_line, !in_line && side > along, along + 2 * side);
        if along > 0 && best.is_none_or(|(b, _)| rank < b) {
            best = Some((rank, key));
        }
    }
    best.map(|(_, k)| k)
}

/// The last of `rects` (drawn last, so on top) that contains `p`.
pub fn topmost<K: Copy>(rects: impl IntoIterator<Item = (K, Rect)>, p: FxVec2) -> Option<K> {
    rects.into_iter().filter(|(_, r)| r.contains(p)).last().map(|(k, _)| k)
}

/// The nine pieces that draw a bordered image over `dst` without
/// stretching its corners: `src` is the image's rectangle in its texture,
/// `border` its left, top, right and bottom borders in texels, and `scale`
/// screen pixels per texel for the borders. Borders shrink evenly when
/// `dst` is too small for them. Each piece is (source, destination), x y w
/// h; empty pieces are left out. With no border it's one piece.
pub fn nine_slice(
    src: [f32; 4],
    border: [f32; 4],
    dst: [f32; 4],
    scale: f32,
) -> Vec<([f32; 4], [f32; 4])> {
    let [sx, sy, sw, sh] = src;
    let [x, y, w, h] = dst;
    let [l, t, r, b] = border;
    if l + t + r + b <= 0.0 {
        return vec![(src, dst)];
    }
    let fit = |a: f32, b: f32, room: f32| {
        let (a, b) = (a * scale, b * scale);
        let over = (a + b - room).max(0.0);
        let share = if a + b > 0.0 { over / (a + b) } else { 0.0 };
        ((a - a * share).round(), (b - b * share).round())
    };
    let (dl, dr) = fit(l, r, w);
    let (dt, db) = fit(t, b, h);
    let src_x = [sx, sx + l, sx + sw - r, sx + sw];
    let src_y = [sy, sy + t, sy + sh - b, sy + sh];
    let dst_x = [x, x + dl, x + w - dr, x + w];
    let dst_y = [y, y + dt, y + h - db, y + h];
    let mut out = Vec::with_capacity(9);
    for row in 0..3 {
        for col in 0..3 {
            let (pw, ph) = (src_x[col + 1] - src_x[col], src_y[row + 1] - src_y[row]);
            let (qw, qh) = (dst_x[col + 1] - dst_x[col], dst_y[row + 1] - dst_y[row]);
            if pw > 0.0 && ph > 0.0 && qw > 0.0 && qh > 0.0 {
                out.push(([src_x[col], src_y[row], pw, ph], [dst_x[col], dst_y[row], qw, qh]));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(v: i32) -> Fx {
        Fx::from_px(v)
    }

    #[test]
    fn corner_anchors_stay_in_their_corner_on_any_screen() {
        let a = Anchors::at(Align::BottomRight, FxVec2::from_px(-10, -10), FxVec2::from_px(40, 20));
        for (w, h) in [(640, 360), (1920, 1080), (800, 1000)] {
            let r = a.place(Rect::px(0, 0, w, h));
            assert_eq!((r.right(), r.bottom()), (px(w - 10), px(h - 10)), "{w}x{h}");
            assert_eq!((r.w, r.h), (px(40), px(20)));
        }
    }

    #[test]
    fn stretched_insets_follow_the_parent_and_unplace_inverts_place() {
        let a = Anchors::stretched(px(10), px(20), px(30), px(40));
        let r = a.place(Rect::px(0, 0, 200, 100));
        assert_eq!(r, Rect::px(10, 20, 160, 40));
        let moved = Rect::px(5, 6, 70, 80);
        let back = a.unplace(Rect::px(0, 0, 200, 100), moved);
        assert_eq!(back.place(Rect::px(0, 0, 200, 100)), moved);
    }

    #[test]
    fn the_scale_follows_width_height_or_a_mix() {
        let s = |w, h, m, pp| scale_with_screen([640, 360], (px(w), px(h)), m, pp);
        assert_eq!(s(1280, 720, 50, true), px(2));
        assert_eq!(s(1920, 720, 0, false), px(3));
        assert_eq!(s(1920, 720, 100, false), px(2));
        assert_eq!(s(1600, 900, 0, true), px(2), "2.5 rounds down when pixel perfect");
        assert_eq!(s(320, 180, 0, true), Fx::from_subpx(0, 128), "below one stays exact");
    }

    #[test]
    fn fitting_keeps_the_reference_on_ultrawide_and_narrow_screens() {
        let fit = |w, h, m, pp| scale_with_screen_fit([640, 360], (px(w), px(h)), m, true, pp);
        let blend = |w, h, m, pp| scale_with_screen([640, 360], (px(w), px(h)), m, pp);
        // 16:9 screens: fitting changes nothing.
        for (w, h) in [(1280, 720), (1920, 1080), (2560, 1440), (3840, 2160)] {
            for m in [0, 50, 100] {
                assert_eq!(fit(w, h, m, true), blend(w, h, m, true), "{w}x{h} at {m}");
            }
        }
        // 32:9 (5120x1440): the half-and-half blend is 6, which leaves only
        // 240 canvas pixels of height; fitting holds it to the height's 4.
        assert_eq!(blend(5120, 1440, 50, true), px(6));
        assert_eq!(fit(5120, 1440, 50, true), px(4));
        assert_eq!(fit(5120, 1440, 0, false), px(4));
        // 21:9: 3440x1440 by height is 4 (860x360 canvas pixels), and
        // 2560x1080 is 3 (853x360) whether pixel perfect or not.
        assert_eq!(fit(3440, 1440, 50, false), px(4));
        assert_eq!(fit(3440, 1440, 50, true), px(4));
        assert_eq!(fit(2560, 1080, 50, false), px(3));
        // 4:3 and 16:10: the width holds it instead.
        assert_eq!(fit(1600, 1200, 50, true), px(2));
        assert_eq!(fit(1920, 1200, 100, false), px(3));
        // Every match keeps the whole reference on screen.
        for (w, h) in [(2560, 1080), (3440, 1440), (5120, 1440), (1024, 768), (1080, 1920)] {
            for m in [0, 25, 50, 75, 100] {
                for pp in [false, true] {
                    let s = fit(w, h, m, pp);
                    assert!(px(640) * s <= px(w) && px(360) * s <= px(h), "{w}x{h} m{m} {pp}");
                }
            }
        }
    }

    #[test]
    fn rows_columns_and_grids_place_children() {
        let sizes = [FxVec2::from_px(20, 10), FxVec2::from_px(30, 10)];
        let stack = Stack { spacing: px(5), align: Align::Center, ..Stack::default() };
        let r = row(Rect::px(0, 0, 101, 40), &sizes, stack);
        assert_eq!(r, vec![Rect::px(23, 15, 20, 10), Rect::px(48, 15, 30, 10)]);
        let c = column(Rect::px(0, 0, 100, 41), &sizes, Stack { fill_across: true, ..stack });
        assert_eq!(c, vec![Rect::px(0, 8, 100, 10), Rect::px(0, 23, 100, 10)]);
        let g = grid(
            Rect::px(0, 0, 100, 100),
            5,
            FxVec2::from_px(20, 20),
            FxVec2::from_px(4, 4),
            2,
            Align::TopLeft,
        );
        assert_eq!(g[1], Rect::px(24, 0, 20, 20));
        assert_eq!(g[4], Rect::px(0, 48, 20, 20));
    }

    #[test]
    fn navigation_prefers_what_is_in_line() {
        let cells = grid(
            Rect::px(0, 0, 300, 300),
            6,
            FxVec2::from_px(40, 40),
            FxVec2::from_px(10, 10),
            3,
            Align::TopLeft,
        );
        let all = || cells.iter().copied().enumerate();
        assert_eq!(nearest(cells[0], all(), Dir::Right), Some(1));
        assert_eq!(nearest(cells[0], all(), Dir::Down), Some(3));
        assert_eq!(nearest(cells[4], all(), Dir::Up), Some(1));
        assert_eq!(nearest(cells[2], all(), Dir::Right), None);
        // A wide box above whose centre is a little to the right loses to
        // the cell beside: it's outside the 45 degree cone.
        let wide = Rect::px(0, -60, 200, 40);
        let with_wide = || all().chain([(9, wide)]);
        assert_eq!(nearest(cells[0], with_wide(), Dir::Right), Some(1));
        assert_eq!(nearest(cells[0], with_wide(), Dir::Up), Some(9));
        // Even when its centre is inside the cone, a box above loses to the
        // one in line beside.
        let (from, beside) = (Rect::px(200, 0, 40, 40), Rect::px(0, 0, 40, 40));
        let above = Rect::px(60, -40, 200, 34);
        assert_eq!(nearest(from, [(0, beside), (9, above)], Dir::Left), Some(0));
        assert_eq!(nearest(from, [(0, beside), (9, above)], Dir::Up), Some(9));
        // A tab above the right end of a column of rows goes down to the
        // first row, though its centre is well off to the side.
        let tab = Rect::px(180, 0, 90, 18);
        let rows = (0..4).map(|i| (i, Rect::px(100, 30 + 20 * i, 120, 10)));
        assert_eq!(nearest(tab, rows, Dir::Down), Some(0));
        assert_eq!(topmost(all(), FxVec2::from_px(55, 55)), Some(4));
        assert_eq!(topmost(all(), FxVec2::from_px(45, 5)), None, "in the gap");
    }

    #[test]
    fn pointer_fractions_clamp_to_the_edges() {
        let r = Rect::px(10, 10, 100, 50);
        assert_eq!(r.fraction_of(FxVec2::from_px(60, 35), 10_000), [5_000, 5_000]);
        assert_eq!(r.fraction_of(FxVec2::from_px(500, -5), 10_000), [10_000, 0]);
    }

    #[test]
    fn nine_slices_keep_corners_and_shrink_borders_that_do_not_fit() {
        let pieces = nine_slice([0.0, 0.0, 24.0, 24.0], [8.0; 4], [0.0, 0.0, 100.0, 60.0], 2.0);
        assert_eq!(pieces.len(), 9);
        assert_eq!(pieces[0], ([0.0, 0.0, 8.0, 8.0], [0.0, 0.0, 16.0, 16.0]));
        assert_eq!(pieces[4].1, [16.0, 16.0, 68.0, 28.0], "the middle stretches");
        let tight = nine_slice([0.0, 0.0, 24.0, 24.0], [8.0; 4], [0.0, 0.0, 16.0, 16.0], 2.0);
        assert!(tight.iter().all(|(_, d)| d[2] <= 8.0), "corners share what room there is");
        assert_eq!(nine_slice([0.0; 4], [0.0; 4], [1.0, 2.0, 3.0, 4.0], 1.0).len(), 1);
    }
}
