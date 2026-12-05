//! Where every UI element is: a pure function of the scene and the screen's
//! size, in fixed point, so the simulation (navigation) and every host
//! (drawing, hit-testing, the editor) agree on it.
//!
//! Each canvas lays its elements out in canvas pixels inside a root as big
//! as the screen divided by the canvas's scale; the results are then given
//! in screen pixels (overlay canvases) or world pixels (world canvases).

use reign::assets::{Font, Handle};
use reign::core::{Fx, FxVec2};
use reign::scene::{ObjectId, Scene};

use super::{
    Canvas, ContentSizeFitter, FitMode, GridLayout, HorizontalLayout, Padding, RectTransform,
    RenderMode, UiAlign, UiImage, UiSlider, UiText, UiToggle, VerticalLayout, div,
};

pub use reign::ui::Rect;

/// `r` less its padding.
fn inset(r: Rect, p: &Padding) -> Rect {
    let f = |v: i16| Fx::from_px(v.into());
    r.inset(f(p.left), f(p.top), f(p.right), f(p.bottom))
}

/// One element's place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Element {
    pub id: ObjectId,
    /// The canvas it's on.
    pub canvas: ObjectId,
    /// Its rectangle in canvas pixels.
    pub local: Rect,
    /// Its rectangle where it's drawn: screen pixels on an overlay canvas,
    /// world pixels on a world canvas.
    pub rect: Rect,
    /// Screen (or world) pixels per canvas pixel.
    pub scale: Fx,
    /// On a world canvas.
    pub world: bool,
}

/// Every element of every active canvas, in drawing order: canvases by
/// `sort_order` (then id), each canvas's elements parents first, in
/// hierarchy order, so later ones draw over earlier ones. The canvases
/// themselves are included, first in their run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UiLayout {
    pub elements: Vec<Element>,
}

impl UiLayout {
    pub fn get(&self, id: ObjectId) -> Option<&Element> {
        self.elements.iter().find(|e| e.id == id)
    }
}

/// The font's glyph size, by handle: how big text is.
pub type Cells<'a> = &'a dyn Fn(Handle<Font>) -> [u32; 2];

/// The glyph size of the project's fonts (the built-in one's without
/// assets).
pub fn font_cells(handle: Handle<Font>) -> [u32; 2] {
    crate::DB.get().and_then(|db| db.load(handle).ok()).map_or(crate::font::CELL, |font| font.cell)
}

/// Lays out every active canvas for a screen `screen` pixels big.
pub fn layout(scene: &Scene, screen: (Fx, Fx), cells: Cells) -> UiLayout {
    let mut roots: Vec<(i16, ObjectId)> = scene
        .iter::<Canvas>()
        .filter(|(id, _)| scene.parent(*id).and_then(|p| super::canvas_of(scene, p)).is_none())
        .map(|(id, c)| (c.sort_order, id))
        .collect();
    roots.sort();
    let mut out = UiLayout::default();
    for (_, id) in roots {
        let Some(canvas) = scene.get::<Canvas>(id) else { continue };
        let (scale, root, origin) = match canvas.render_mode {
            RenderMode::ScreenOverlay => {
                let s = canvas.scale_for(screen.0, screen.1);
                (s, Rect::new(Fx::ZERO, Fx::ZERO, div(screen.0, s), div(screen.1, s)), None)
            }
            RenderMode::World => {
                let [w, h] = canvas.reference.map(i32::from);
                (Fx::ONE, Rect::px(0, 0, w, h), Some(scene.world_position(id)))
            }
        };
        let mut placer =
            Placer { scene, cells, out: &mut out, canvas: id, scale, origin, showing: None };
        placer.push(id, root);
        placer.children(id, root);
    }
    out
}

/// One canvas laid out as the Canvas tab's design view shows it: on a
/// screen `screen` big as an overlay (a world canvas too, scaled to the
/// screen's width), with `showing` the one screen shown of its
/// [`UiScreen`](super::UiScreen)s whatever their `active` boxes say
/// (`None` goes by them).
pub fn design_layout(
    scene: &Scene,
    canvas: ObjectId,
    screen: (Fx, Fx),
    showing: Option<ObjectId>,
    cells: Cells,
) -> UiLayout {
    let mut out = UiLayout::default();
    let Some(c) = scene.get::<Canvas>(canvas) else { return out };
    let scale = match c.render_mode {
        RenderMode::ScreenOverlay => c.scale_for(screen.0, screen.1),
        RenderMode::World => div(screen.0, Fx::from_px(i32::from(c.reference[0].max(1)))),
    };
    let root = Rect::new(Fx::ZERO, Fx::ZERO, div(screen.0, scale), div(screen.1, scale));
    let mut placer =
        Placer { scene, cells, out: &mut out, canvas, scale, origin: None, showing: Some(showing) };
    placer.push(canvas, root);
    placer.children(canvas, root);
    out
}

/// The layout as the simulation sees it: every overlay canvas at its own
/// reference resolution. Navigation measures directions with it, so it
/// never depends on anyone's window.
pub fn reference_layout(scene: &Scene, cells: Cells) -> UiLayout {
    let size = scene
        .iter::<Canvas>()
        .next()
        .map_or([640, 360], |(_, c)| c.reference.map(|v| i32::from(v.max(1))));
    layout(scene, (Fx::from_px(size[0]), Fx::from_px(size[1])), cells)
}

struct Placer<'a> {
    scene: &'a Scene,
    cells: Cells<'a>,
    out: &'a mut UiLayout,
    canvas: ObjectId,
    scale: Fx,
    origin: Option<FxVec2>,
    /// The design view's choice of screen, over the `active` boxes of the
    /// canvas's screens.
    showing: Option<Option<ObjectId>>,
}

impl Placer<'_> {
    fn push(&mut self, id: ObjectId, local: Rect) {
        let (rect, world) = match self.origin {
            Some(o) => (local.shifted(o), true),
            None => (local.scaled(self.scale), false),
        };
        self.out.elements.push(Element {
            id,
            canvas: self.canvas,
            local,
            rect,
            scale: self.scale,
            world,
        });
    }

    /// Places `parent`'s active children inside `area` (its rectangle), and
    /// theirs in turn.
    fn children(&mut self, parent: ObjectId, area: Rect) {
        let kids: Vec<ObjectId> = self
            .scene
            .children(parent)
            .iter()
            .copied()
            .filter(|&c| match self.showing {
                Some(Some(shown))
                    if parent == self.canvas && self.scene.has::<super::UiScreen>(c) =>
                {
                    c == shown
                }
                _ => self.scene.object(c).is_some_and(|o| o.active),
            })
            .filter(|&c| !hidden_check(self.scene, parent, c))
            .collect();
        let rects = match group_rects(self.scene, self.cells, parent, area, &kids) {
            Some(rects) => rects,
            None => kids.iter().map(|&c| self.rect_of(parent, c, area)).collect(),
        };
        for (c, r) in kids.into_iter().zip(rects) {
            self.push(c, r);
            self.children(c, r);
        }
    }

    /// Where a child's RectTransform puts it in its parent's `area`.
    fn rect_of(&self, parent: ObjectId, id: ObjectId, area: Rect) -> Rect {
        let mut rt = self.scene.get::<RectTransform>(id).cloned().unwrap_or_else(|| {
            // Without a RectTransform it fills its parent.
            RectTransform::stretched(0)
        });
        // A slider's fill runs from the left to the value, and its handle
        // sits at it.
        if let Some(slider) = self.scene.get::<UiSlider>(parent) {
            let f = slider.fraction();
            if slider.fill == Some(id) {
                rt.anchor_min.x = Fx::ZERO;
                rt.anchor_max.x = f;
            }
            if slider.handle == Some(id) {
                rt.anchor_min.x = f;
                rt.anchor_max.x = f;
            }
        }
        if let Some(fit) = self.scene.get::<ContentSizeFitter>(id) {
            let want = preferred(self.scene, self.cells, id);
            if fit.horizontal == FitMode::Preferred {
                rt.size.x = want.x - (rt.anchor_max.x - rt.anchor_min.x) * area.w;
            }
            if fit.vertical == FitMode::Preferred {
                rt.size.y = want.y - (rt.anchor_max.y - rt.anchor_min.y) * area.h;
            }
        }
        place(&rt, area)
    }
}

/// Where `rt` puts an element in `area`.
pub fn place(rt: &RectTransform, area: Rect) -> Rect {
    rt.anchors().place(area)
}

/// The RectTransform values that put an element at `rect` in `area`,
/// keeping its anchors and pivot: what the editor writes when an element
/// is moved or resized.
pub fn unplace(rt: &RectTransform, area: Rect, rect: Rect) -> RectTransform {
    let a = rt.anchors().unplace(area, rect);
    RectTransform { position: a.position, size: a.size, ..rt.clone() }
}

/// Whether `child` is the check of a toggle (`parent`) that's off.
fn hidden_check(scene: &Scene, parent: ObjectId, child: ObjectId) -> bool {
    scene.get::<UiToggle>(parent).is_some_and(|t| !t.on && t.check == Some(child))
}

/// How big `id` wants to be, in canvas pixels: its layout group's
/// children with padding and spacing, its text (or its RectTransform's
/// size if that's bigger), else its RectTransform's size.
pub fn preferred(scene: &Scene, cells: Cells, id: ObjectId) -> FxVec2 {
    let kids = || -> Vec<FxVec2> {
        scene
            .children(id)
            .iter()
            .filter(|&&c| scene.object(c).is_some_and(|o| o.active))
            .filter(|&&c| !hidden_check(scene, id, c))
            .map(|&c| preferred(scene, cells, c))
            .collect()
    };
    let pad = |p: &Padding| {
        (
            Fx::from_px(i32::from(p.left) + i32::from(p.right)),
            Fx::from_px(i32::from(p.top) + i32::from(p.bottom)),
        )
    };
    let gaps = |n: usize, s: i16| Fx::from_px(i32::from(s) * (n.max(1) as i32 - 1));
    if let Some(g) = scene.get::<HorizontalLayout>(id) {
        let k = kids();
        let (pw, ph) = pad(&g.padding);
        let w = k.iter().fold(Fx::ZERO, |a, v| a + v.x) + gaps(k.len(), g.spacing);
        let h = k.iter().map(|v| v.y).max().unwrap_or(Fx::ZERO);
        return FxVec2::new(w + pw, h + ph);
    }
    if let Some(g) = scene.get::<VerticalLayout>(id) {
        let k = kids();
        let (pw, ph) = pad(&g.padding);
        let h = k.iter().fold(Fx::ZERO, |a, v| a + v.y) + gaps(k.len(), g.spacing);
        let w = k.iter().map(|v| v.x).max().unwrap_or(Fx::ZERO);
        return FxVec2::new(w + pw, h + ph);
    }
    if let Some(g) = scene.get::<GridLayout>(id) {
        let n = kids().len();
        let columns = if g.columns == 0 { n.max(1) } else { usize::from(g.columns) };
        let rows = n.div_ceil(columns.max(1));
        let (pw, ph) = pad(&g.padding);
        let [cw, ch] = g.cell.map(i32::from);
        let w = Fx::from_px(cw * columns.min(n.max(1)) as i32)
            + gaps(columns.min(n.max(1)), g.spacing[0]);
        let h = Fx::from_px(ch * rows as i32) + gaps(rows, g.spacing[1]);
        return FxVec2::new(w + pw, h + ph);
    }
    if let Some(t) = scene.get::<UiText>(id) {
        // Its text, or more if its RectTransform asks for more (a label
        // that keeps its width as its number grows).
        let [w, h] = text_size(t, cells, None);
        let at_least = scene.get::<RectTransform>(id).map_or(FxVec2::ZERO, |rt| rt.size);
        return FxVec2::new(w.max(at_least.x), h.max(at_least.y));
    }
    scene.get::<RectTransform>(id).map_or(FxVec2::ZERO, |rt| rt.size)
}

/// A text's size in canvas pixels, wrapped to `width` if given.
pub fn text_size(t: &UiText, cells: Cells, width: Option<Fx>) -> [Fx; 2] {
    let [cw, ch] = cells(t.font);
    let scale = i32::from(t.scale.max(1));
    let (gw, gh) = (Fx::from_px(cw as i32 * scale), Fx::from_px(ch as i32 * scale));
    let max = width.map(|w| (w.raw() / gw.raw().max(1)).max(1) as usize);
    let lines = t.lines(max);
    let longest = lines.iter().map(|l| l.chars().count()).max().unwrap_or(0);
    [gw * longest as i32, gh * lines.len() as i32]
}

/// The rectangles a layout group on `parent` gives `kids` inside `area`,
/// or `None` if it has none.
fn group_rects(
    scene: &Scene,
    cells: Cells,
    parent: ObjectId,
    area: Rect,
    kids: &[ObjectId],
) -> Option<Vec<Rect>> {
    use reign::ui::{Stack, column, grid, row};
    let want = || kids.iter().map(|&c| preferred(scene, cells, c)).collect::<Vec<FxVec2>>();
    let px = |v: i16| Fx::from_px(v.into());
    if let Some(g) = scene.get::<HorizontalLayout>(parent) {
        let stack = Stack {
            spacing: px(g.spacing),
            align: g.align.into(),
            fill_along: g.fill_width,
            fill_across: g.fill_height,
        };
        return Some(row(inset(area, &g.padding), &want(), stack));
    }
    if let Some(g) = scene.get::<VerticalLayout>(parent) {
        let stack = Stack {
            spacing: px(g.spacing),
            align: g.align.into(),
            fill_along: g.fill_height,
            fill_across: g.fill_width,
        };
        return Some(column(inset(area, &g.padding), &want(), stack));
    }
    if let Some(g) = scene.get::<GridLayout>(parent) {
        let cell = FxVec2::new(Fx::from_px(g.cell[0].into()), Fx::from_px(g.cell[1].into()));
        let spacing = FxVec2::new(px(g.spacing[0]), px(g.spacing[1]));
        let at = inset(area, &g.padding);
        return Some(grid(at, kids.len(), cell, spacing, usize::from(g.columns), g.align.into()));
    }
    None
}

/// Whether `id` catches the pointer: a selectable, or an image or text
/// with `raycast`.
pub fn catches_pointer(scene: &Scene, id: ObjectId) -> bool {
    super::is_selectable(scene, id)
        || scene.get::<UiImage>(id).is_some_and(|i| i.raycast)
        || scene.get::<UiText>(id).is_some_and(|t| t.raycast)
}

/// Where a block `size` big sits in `area` by `align`: text in its
/// rectangle.
pub fn aligned(area: Rect, size: [Fx; 2], align: UiAlign) -> FxVec2 {
    reign::ui::aligned(area, FxVec2::new(size[0], size[1]), align.into())
}
