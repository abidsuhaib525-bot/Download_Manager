//! Visual design tokens: an ink-graphite desktop palette with one warm signal accent.

use egui::{Color32, CornerRadius, FontFamily, FontId, Margin, Shadow, Stroke, TextStyle, Vec2};

// Surfaces, darkest to lightest.
pub const BG: Color32 = Color32::from_rgb(0x0B, 0x0D, 0x11);
pub const SIDEBAR: Color32 = Color32::from_rgb(0x0F, 0x12, 0x18);
pub const PANEL: Color32 = Color32::from_rgb(0x12, 0x16, 0x1D);
pub const CARD: Color32 = Color32::from_rgb(0x17, 0x1C, 0x25);
pub const CARD_HOVER: Color32 = Color32::from_rgb(0x1C, 0x22, 0x2D);
pub const INPUT: Color32 = Color32::from_rgb(0x0E, 0x11, 0x16);
pub const STROKE: Color32 = Color32::from_rgb(0x24, 0x2B, 0x38);
pub const STROKE_SOFT: Color32 = Color32::from_rgb(0x1A, 0x20, 0x2A);

// Type.
pub const TEXT: Color32 = Color32::from_rgb(0xEC, 0xEF, 0xF4);
pub const TEXT_2: Color32 = Color32::from_rgb(0x9A, 0xA4, 0xB2);
pub const TEXT_3: Color32 = Color32::from_rgb(0x63, 0x6E, 0x7E);

// Semantics.
pub const ACCENT: Color32 = Color32::from_rgb(0xF5, 0xA5, 0x24);
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(0xFF, 0xB8, 0x4D);
pub const ACCENT_INK: Color32 = Color32::from_rgb(0x1A, 0x12, 0x02);
pub const GREEN: Color32 = Color32::from_rgb(0x3D, 0xD6, 0x8C);
pub const BLUE: Color32 = Color32::from_rgb(0x5B, 0x9D, 0xFF);
pub const RED: Color32 = Color32::from_rgb(0xFF, 0x6B, 0x6B);
pub const VIOLET: Color32 = Color32::from_rgb(0xA7, 0x8B, 0xFA);

pub fn tint(color: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

pub fn soft_shadow() -> Shadow {
    Shadow {
        offset: [0, 10],
        blur: 32,
        spread: 0,
        color: Color32::from_black_alpha(110),
    }
}

pub fn modal_shadow() -> Shadow {
    Shadow {
        offset: [0, 18],
        blur: 56,
        spread: 0,
        color: Color32::from_black_alpha(160),
    }
}

pub fn apply(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.families.insert(
        FontFamily::Name("ui".into()),
        fonts.families[&FontFamily::Proportional].clone(),
    );
    ctx.set_fonts(fonts);
    ctx.set_theme(egui::ThemePreference::Dark);

    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = PANEL;
    v.extreme_bg_color = INPUT;
    v.faint_bg_color = CARD;
    v.window_stroke = Stroke::new(1.0, STROKE);
    v.window_corner_radius = CornerRadius::same(16);
    v.menu_corner_radius = CornerRadius::same(10);
    v.override_text_color = Some(TEXT);
    v.hyperlink_color = ACCENT;
    v.selection.bg_fill = tint(ACCENT, 58);
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    v.widgets.noninteractive.bg_fill = CARD;
    v.widgets.noninteractive.weak_bg_fill = CARD;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, STROKE_SOFT);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_2);
    v.widgets.noninteractive.corner_radius = CornerRadius::same(10);

    v.widgets.inactive.bg_fill = CARD;
    v.widgets.inactive.weak_bg_fill = CARD;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, STROKE);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.inactive.corner_radius = CornerRadius::same(10);

    v.widgets.hovered.bg_fill = CARD_HOVER;
    v.widgets.hovered.weak_bg_fill = CARD_HOVER;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x35, 0x3F, 0x50));
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.hovered.corner_radius = CornerRadius::same(10);

    v.widgets.active.bg_fill = tint(ACCENT, 46);
    v.widgets.active.weak_bg_fill = tint(ACCENT, 46);
    v.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    v.widgets.active.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.active.corner_radius = CornerRadius::same(10);

    v.widgets.open.bg_fill = CARD_HOVER;
    v.widgets.open.weak_bg_fill = CARD_HOVER;
    v.widgets.open.bg_stroke = Stroke::new(1.0, STROKE);
    v.widgets.open.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.open.corner_radius = CornerRadius::same(10);

    ctx.all_styles_mut(|style| {
        style.text_styles = [
            (TextStyle::Heading, FontId::new(24.0, FontFamily::Proportional)),
            (TextStyle::Body, FontId::new(14.0, FontFamily::Proportional)),
            (TextStyle::Button, FontId::new(14.0, FontFamily::Proportional)),
            (TextStyle::Small, FontId::new(11.5, FontFamily::Proportional)),
            (TextStyle::Monospace, FontId::new(13.0, FontFamily::Monospace)),
        ]
        .into();
        style.visuals = v.clone();
        style.spacing.item_spacing = Vec2::new(8.0, 8.0);
        style.spacing.button_padding = Vec2::new(12.0, 7.0);
        style.spacing.window_margin = Margin::same(0);
        style.spacing.menu_margin = Margin::same(6);
        style.spacing.scroll.bar_width = 8.0;
        style.spacing.scroll.floating = true;
        style.spacing.interact_size.y = 32.0;
    });
}

/// Card surface used for grouped settings.
pub fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, STROKE_SOFT))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(14))
}

/// Elevated modal surface.
pub fn modal_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0, STROKE))
        .corner_radius(CornerRadius::same(16))
        .inner_margin(Margin::same(22))
        .shadow(modal_shadow())
}
