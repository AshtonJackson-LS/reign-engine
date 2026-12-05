//! The editor's look: one dark theme, quiet greys with a single blue
//! accent, set on the egui context once when the editor opens.

use egui::{Color32, CornerRadius, Stroke, Theme, vec2};

/// The accent: selection, focus and the active play controls.
pub(crate) const ACCENT: Color32 = Color32::from_rgb(64, 132, 214);

const fn grey(v: u8) -> Color32 {
    Color32::from_rgb(v, v, v.saturating_add(3))
}

/// Applies the theme to `ctx`, dark whatever the system prefers.
pub(crate) fn apply(ctx: &egui::Context) {
    ctx.set_theme(Theme::Dark);
    ctx.style_mut_of(Theme::Dark, |style| {
        let spacing = &mut style.spacing;
        spacing.item_spacing = vec2(6.0, 4.0);
        spacing.button_padding = vec2(7.0, 3.0);
        spacing.menu_margin = egui::Margin::same(6);
        spacing.window_margin = egui::Margin::same(8);
        spacing.interact_size.y = 20.0;
        spacing.indent = 14.0;

        let v = &mut style.visuals;
        v.dark_mode = true;
        v.panel_fill = grey(38);
        v.window_fill = grey(42);
        v.faint_bg_color = grey(44);
        v.extreme_bg_color = grey(24);
        v.code_bg_color = grey(30);
        v.window_stroke = Stroke::new(1.0, grey(22));
        v.window_corner_radius = CornerRadius::same(6);
        v.menu_corner_radius = CornerRadius::same(5);
        v.hyperlink_color = Color32::from_rgb(110, 170, 240);
        v.selection.bg_fill = ACCENT.gamma_multiply(0.75);
        v.selection.stroke = Stroke::new(1.0, Color32::from_rgb(150, 195, 250));
        v.warn_fg_color = Color32::from_rgb(235, 185, 90);
        v.error_fg_color = Color32::from_rgb(235, 95, 95);

        let radius = CornerRadius::same(3);
        let w = &mut v.widgets;
        w.noninteractive.bg_fill = grey(38);
        w.noninteractive.weak_bg_fill = grey(38);
        w.noninteractive.bg_stroke = Stroke::new(1.0, grey(28));
        w.noninteractive.fg_stroke = Stroke::new(1.0, grey(200));
        w.noninteractive.corner_radius = radius;

        w.inactive.bg_fill = grey(58);
        w.inactive.weak_bg_fill = grey(52);
        w.inactive.bg_stroke = Stroke::NONE;
        w.inactive.fg_stroke = Stroke::new(1.0, grey(215));
        w.inactive.corner_radius = radius;

        w.hovered.bg_fill = grey(70);
        w.hovered.weak_bg_fill = grey(66);
        w.hovered.bg_stroke = Stroke::new(1.0, grey(95));
        w.hovered.fg_stroke = Stroke::new(1.5, grey(240));
        w.hovered.corner_radius = radius;
        w.hovered.expansion = 0.0;

        w.active.bg_fill = grey(80);
        w.active.weak_bg_fill = grey(78);
        w.active.bg_stroke = Stroke::new(1.0, ACCENT);
        w.active.fg_stroke = Stroke::new(1.5, Color32::WHITE);
        w.active.corner_radius = radius;
        w.active.expansion = 0.0;

        w.open.bg_fill = grey(54);
        w.open.weak_bg_fill = grey(54);
        w.open.bg_stroke = Stroke::new(1.0, grey(80));
        w.open.fg_stroke = Stroke::new(1.0, grey(235));
        w.open.corner_radius = radius;
    });
}

/// The dock's tabs and separators, matched to the theme.
pub(crate) fn dock_style(style: &egui::Style) -> egui_dock::Style {
    let mut dock = egui_dock::Style::from_egui(style);
    dock.tab_bar.fill_tab_bar = true;
    dock.tab_bar.bg_fill = grey(30);
    dock.tab_bar.hline_color = grey(24);
    dock.separator.color_idle = grey(26);
    dock.separator.color_hovered = ACCENT.gamma_multiply(0.7);
    dock.separator.color_dragged = ACCENT;
    dock.tab.active.bg_fill = grey(38);
    dock.tab.focused.bg_fill = grey(38);
    dock.tab.inactive.bg_fill = grey(30);
    dock.tab.hovered.bg_fill = grey(44);
    dock.tab.active.text_color = grey(235);
    dock.tab.focused.text_color = Color32::WHITE;
    dock.tab.inactive.text_color = grey(150);
    dock.tab.hovered.text_color = grey(215);
    dock
}
