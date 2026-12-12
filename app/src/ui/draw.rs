//! Drawing the UI: images (plain, stretched or 9-sliced) and text, in the
//! layout's order. Overlay canvases go on the renderer's
//! [`Layer::Screen`], across the whole window in its own pixels; world
//! canvases are drawn in the world, where their objects are.

use reign::assets::{AssetDb, Handle, Texture};
use reign::render::{Color, Layer, Renderer, TextureId};
use reign::scene::{ObjectId, Rgba8, Scene};

use super::layout::{Element, UiLayout, text_size};
use super::{UiImage, UiText, multiply, tint_of};
use crate::font::glyph_rect;

/// Uploads (or finds) a texture for drawing.
pub type Textures<'a> = &'a mut dyn FnMut(&mut Renderer, Handle<Texture>) -> Option<TextureId>;

/// Draws every element of the overlay canvases over the whole window.
pub fn draw_overlay(
    r: &mut Renderer,
    db: &AssetDb,
    scene: &Scene,
    layout: &UiLayout,
    tex: Textures,
) {
    if !layout.elements.iter().any(|e| !e.world) {
        return;
    }
    r.set_layer(Layer::Screen);
    // A seat's canvas only for its own player (see crate::seat).
    for e in layout
        .elements
        .iter()
        .filter(|e| !e.world && crate::seat::look(scene, e.id) != crate::seat::Look::Hide)
    {
        element(r, db, scene, e, tex);
    }
    r.set_layer(Layer::World);
}

/// Draws the world canvas `canvas`'s elements, in world pixels.
pub fn draw_world_canvas(
    r: &mut Renderer,
    db: &AssetDb,
    scene: &Scene,
    layout: &UiLayout,
    canvas: ObjectId,
    tex: Textures,
) {
    for e in layout.elements.iter().filter(|e| e.world && e.canvas == canvas) {
        element(r, db, scene, e, tex);
    }
}

fn color(c: Rgba8) -> Color {
    Color::rgba8(c.r, c.g, c.b, c.a)
}

/// One element: its image, then its text.
pub fn element(r: &mut Renderer, db: &AssetDb, scene: &Scene, e: &Element, tex: Textures) {
    let tint = tint_of(scene, e.id).unwrap_or(Rgba8::WHITE);
    if let Some(image) = scene.get::<UiImage>(e.id) {
        draw_image(r, db, image, e, multiply(image.color, tint), tex);
    }
    if let Some(text) = scene.get::<UiText>(e.id) {
        draw_text(r, db, text, e, tex);
    }
}

fn draw_image(
    r: &mut Renderer,
    db: &AssetDb,
    image: &UiImage,
    e: &Element,
    c: Rgba8,
    tex: Textures,
) {
    let [x, y, w, h] = e.rect.snapped_f32();
    if w <= 0.0 || h <= 0.0 || c.a == 0 {
        return;
    }
    let sprite =
        (!image.sheet.is_none()).then(|| db.load(image.sheet).ok()).flatten().and_then(|sheet| {
            let s = if image.sprite.is_empty() {
                sheet.sprites.first()
            } else {
                sheet.sprite(&image.sprite)
            }?;
            Some((sheet.texture, s.rect, sheet.density.max(1)))
        });
    let Some((texture, rect, density)) = sprite else {
        r.rect(x, y, w, h, color(c));
        return;
    };
    let Some(id) = tex(r, texture) else {
        r.rect(x, y, w, h, color(c));
        return;
    };
    let src = rect.map(|v| v as f32);
    let k = e.scale.to_f32() / f32::from(density);
    for (from, to) in reign::ui::nine_slice(src, image.slice.map(f32::from), [x, y, w, h], k) {
        r.sprite(id, from, to[0], to[1], to[2], to[3], false, color(c));
    }
}

fn draw_text(r: &mut Renderer, db: &AssetDb, text: &UiText, e: &Element, tex: Textures) {
    let Ok(font) = db.load(text.font) else { return };
    let Some(id) = tex(r, font.texture) else { return };
    let cells = |_| font.cell;
    let scale = e.scale.to_f32() * f32::from(text.scale.max(1));
    let (gw, gh) = (font.cell[0] as f32 * scale, font.cell[1] as f32 * scale);
    let lw = font.cell[0] as i32 * i32::from(text.scale.max(1));
    let max = (e.local.w.raw() / (reign::core::Fx::from_px(lw).raw().max(1))).max(1) as usize;
    let lines = text.lines(Some(max));
    let [_, block_h] = text_size(text, &cells, Some(e.local.w));
    let [x, y, w, h] = e.rect.to_f32();
    let (fx, fy) = text.align.fractions();
    let (fx, fy) = (fx.to_f32(), fy.to_f32());
    let top = y + (h - block_h.to_f32() * e.scale.to_f32()) * fy;
    let copies = text.effect.offsets().iter().map(|&(dx, dy)| (dx, dy, text.effect_color));
    for (dx, dy, c) in copies.chain([(0, 0, text.color)]) {
        let (ox, oy) = (dx as f32 * scale, dy as f32 * scale);
        for (row, line) in lines.iter().enumerate() {
            let width = line.chars().count() as f32 * gw;
            let left = (x + (w - width) * fx + ox).round();
            let line_y = (top + row as f32 * gh + oy).round();
            for (column, ch) in line.chars().enumerate() {
                if ch == ' ' {
                    continue;
                }
                let Some(src) = glyph_rect(&font, ch) else { continue };
                let gx = left + column as f32 * gw;
                r.sprite(id, src.map(|v| v as f32), gx, line_y, gw, gh, false, color(c));
            }
        }
    }
}
