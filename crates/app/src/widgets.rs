//! Hand-drawn UI components: no emoji, no stock theme widgets for the chrome.

use egui::{
    Align2, Color32, CornerRadius, FontId, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind,
    Ui, Vec2,
};

use crate::theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Play,
    Pause,
    Close,
    Folder,
    Search,
    Plus,
    Download,
    Check,
    Trash,
    Settings,
}

/// Vector icon drawn inside `rect`; `color` is the stroke/fill tint.
pub fn paint_icon(ui: &Ui, rect: Rect, icon: Icon, color: Color32, stroke: f32) {
    let painter = ui.painter();
    let s = rect.width().min(rect.height());
    let c = rect.center();
    let r = s * 0.30;
    let w = Stroke::new(stroke, color);
    match icon {
        Icon::Play => {
            let pts = vec![
                Pos2::new(c.x - r * 0.62, c.y - r),
                Pos2::new(c.x + r * 0.92, c.y),
                Pos2::new(c.x - r * 0.62, c.y + r),
            ];
            painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
        }
        Icon::Pause => {
            let bar_w = r * 0.55;
            let bar_h = r * 1.9;
            let gap = r * 0.35;
            for sign in [-1.0f32, 1.0] {
                let cx = c.x + sign * (bar_w + gap) / 2.0;
                let bar = Rect::from_center_size(Pos2::new(cx, c.y), Vec2::new(bar_w, bar_h));
                painter.rect_filled(bar, CornerRadius::same(1), color);
            }
        }
        Icon::Close => {
            let d = r * 0.85;
            painter.line_segment([Pos2::new(c.x - d, c.y - d), Pos2::new(c.x + d, c.y + d)], w);
            painter.line_segment([Pos2::new(c.x + d, c.y - d), Pos2::new(c.x - d, c.y + d)], w);
        }
        Icon::Folder => {
            let body = Rect::from_min_max(
                Pos2::new(c.x - r * 1.2, c.y - r * 0.55),
                Pos2::new(c.x + r * 1.2, c.y + r * 0.85),
            );
            let tab = Rect::from_min_max(
                Pos2::new(c.x - r * 1.2, c.y - r * 0.9),
                Pos2::new(c.x - r * 0.2, c.y - r * 0.35),
            );
            painter.rect_filled(tab, CornerRadius::same(2), color);
            painter.rect_filled(body, CornerRadius::same(3), color);
        }
        Icon::Search => {
            painter.circle_stroke(Pos2::new(c.x - r * 0.25, c.y - r * 0.25), r * 0.78, w);
            painter.line_segment(
                [
                    Pos2::new(c.x + r * 0.32, c.y + r * 0.32),
                    Pos2::new(c.x + r * 1.05, c.y + r * 1.05),
                ],
                w,
            );
        }
        Icon::Plus => {
            painter.line_segment([Pos2::new(c.x - r, c.y), Pos2::new(c.x + r, c.y)], w);
            painter.line_segment([Pos2::new(c.x, c.y - r), Pos2::new(c.x, c.y + r)], w);
        }
        Icon::Download => {
            painter.line_segment([Pos2::new(c.x, c.y - r), Pos2::new(c.x, c.y + r * 0.55)], w);
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.65, c.y + r * 0.05),
                    Pos2::new(c.x, c.y + r * 0.7),
                ],
                w,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + r * 0.65, c.y + r * 0.05),
                    Pos2::new(c.x, c.y + r * 0.7),
                ],
                w,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.9, c.y + r * 1.05),
                    Pos2::new(c.x + r * 0.9, c.y + r * 1.05),
                ],
                w,
            );
        }
        Icon::Check => {
            let pts = vec![
                Pos2::new(c.x - r * 0.9, c.y + r * 0.05),
                Pos2::new(c.x - r * 0.25, c.y + r * 0.68),
                Pos2::new(c.x + r * 0.95, c.y - r * 0.62),
            ];
            painter.add(Shape::line(pts, w));
        }
        Icon::Trash => {
            let lid = Rect::from_min_max(
                Pos2::new(c.x - r, c.y - r * 0.72),
                Pos2::new(c.x + r, c.y - r * 0.5),
            );
            painter.rect_filled(lid, CornerRadius::same(1), color);
            let body = Rect::from_min_max(
                Pos2::new(c.x - r * 0.78, c.y - r * 0.42),
                Pos2::new(c.x + r * 0.78, c.y + r * 0.95),
            );
            painter.rect_stroke(body, CornerRadius::same(2), w, StrokeKind::Inside);
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.25, c.y - r * 0.15),
                    Pos2::new(c.x - r * 0.25, c.y + r * 0.6),
                ],
                Stroke::new(stroke * 0.8, color),
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + r * 0.25, c.y - r * 0.15),
                    Pos2::new(c.x + r * 0.25, c.y + r * 0.6),
                ],
                Stroke::new(stroke * 0.8, color),
            );
        }
        Icon::Settings => {
            painter.circle_stroke(c, r * 0.55, w);
            painter.circle_stroke(c, r * 0.95, Stroke::new(stroke * 0.8, color));
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::TAU / 8.0;
                let inner = Pos2::new(c.x + a.cos() * r * 0.95, c.y + a.sin() * r * 0.95);
                let outer = Pos2::new(c.x + a.cos() * r * 1.25, c.y + a.sin() * r * 1.25);
                painter.line_segment([inner, outer], Stroke::new(stroke, color));
            }
        }
    }
}

/// Square icon button that tints on hover.
pub fn icon_button(ui: &mut Ui, icon: Icon, tip: &str, tint_color: Color32, enabled: bool) -> Response {
    let size = Vec2::splat(30.0);
    let (rect, resp) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    if enabled && resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(8), theme::CARD_HOVER);
    }
    let color = if !enabled {
        theme::TEXT_3
    } else if resp.hovered() {
        tint_color
    } else {
        theme::TEXT_2
    };
    paint_icon(ui, rect, icon, color, 1.7);
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip)
    } else {
        resp
    }
}

/// Filled accent button.
pub fn primary_button(ui: &mut Ui, label: &str, icon: Option<Icon>) -> Response {
    let font = FontId::proportional(14.0);
    let text_w = ui
        .painter()
        .layout_no_wrap(label.to_string(), font.clone(), theme::ACCENT_INK)
        .size()
        .x;
    let icon_w = if icon.is_some() { 22.0 } else { 0.0 };
    let width = text_w + icon_w + 28.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 36.0), Sense::click());
    let hovered = resp.hovered();
    let fill = if hovered { theme::ACCENT_HOVER } else { theme::ACCENT };
    ui.painter().rect_filled(rect, CornerRadius::same(10), fill);
    let mut x = rect.center().x - (text_w + icon_w) / 2.0;
    if let Some(icon) = icon {
        let ir = Rect::from_min_size(Pos2::new(x, rect.center().y - 9.0), Vec2::splat(18.0));
        paint_icon(ui, ir, icon, theme::ACCENT_INK, 2.0);
        x += icon_w;
    }
    ui.painter().text(
        Pos2::new(x + text_w / 2.0, rect.center().y),
        Align2::CENTER_CENTER,
        label,
        font,
        theme::ACCENT_INK,
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Quiet outlined button.
pub fn ghost_button(ui: &mut Ui, label: &str) -> Response {
    let font = FontId::proportional(14.0);
    let text_w = ui
        .painter()
        .layout_no_wrap(label.to_string(), font.clone(), theme::TEXT)
        .size()
        .x;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(text_w + 28.0, 36.0), Sense::click());
    let fill = if resp.hovered() { theme::CARD_HOVER } else { Color32::TRANSPARENT };
    ui.painter().rect(
        rect,
        CornerRadius::same(10),
        fill,
        Stroke::new(1.0, theme::STROKE),
        StrokeKind::Inside,
    );
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        font,
        theme::TEXT,
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Small status capsule.
pub fn pill(ui: &mut Ui, label: &str, color: Color32) {
    let font = FontId::proportional(11.5);
    let galley = ui.painter().layout_no_wrap(label.to_string(), font, color);
    let size = Vec2::new(galley.size().x + 16.0, 20.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(10), theme::tint(color, 26));
    ui.painter().circle_filled(
        Pos2::new(rect.left() + 9.0, rect.center().y),
        2.5,
        color,
    );
    ui.painter().galley(
        Pos2::new(rect.left() + 15.0, rect.center().y - galley.size().y / 2.0),
        galley,
        color,
    );
}

/// Rounded progress track with a smooth fill; optional indeterminate shimmer.
pub fn progress_bar(ui: &mut Ui, width: f32, fraction: Option<f32>, color: Color32, height: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let radius = CornerRadius::same((height / 2.0).round() as u8);
    ui.painter().rect_filled(rect, radius, Color32::from_rgb(0x22, 0x28, 0x34));
    if let Some(f) = fraction {
        let f = f.clamp(0.0, 1.0);
        if f > 0.0 {
            let w = (rect.width() * f).max(height.min(rect.width() * f * 2.0));
            let fill = Rect::from_min_size(rect.min, Vec2::new(w.max(height * 0.5).min(rect.width()), height));
            ui.painter().rect_filled(fill, radius, color);
        }
    } else {
        // Unknown total: draw a soft 28% dash at the left so the row reads as alive.
        let fill = Rect::from_min_size(rect.min, Vec2::new(rect.width() * 0.28, height));
        ui.painter().rect_filled(fill, radius, theme::tint(color, 140));
    }
}

/// Custom-styled single-line text field with a leading icon or plain frame.
pub fn text_field(ui: &mut Ui, id: egui::Id, value: &mut String, hint: &str, width: f32) -> Response {
    text_field_with(ui, id, value, hint, width, None)
}

pub fn text_field_with(
    ui: &mut Ui,
    id: egui::Id,
    value: &mut String,
    hint: &str,
    width: f32,
    icon: Option<Icon>,
) -> Response {
    let desired = Vec2::new(width, 36.0);
    let frame = egui::Frame::new()
        .fill(theme::CARD)
        .stroke(Stroke::new(1.0, theme::STROKE_SOFT))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(12, 8));
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let inner = frame.show(&mut child, |ui| {
        ui.set_min_size(Vec2::new(width - 24.0, 20.0));
        if let Some(icon) = icon {
            let (ir, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
            paint_icon(ui, ir, icon, theme::TEXT_3, 1.6);
            ui.add_space(2.0);
        }
        let edit = egui::TextEdit::singleline(value)
            .id(id)
            .frame(egui::Frame::NONE)
            .hint_text(egui::RichText::new(hint).color(theme::TEXT_3))
            .text_color(theme::TEXT)
            .font(FontId::proportional(14.0))
            .desired_width(ui.available_width());
        let resp = ui.add(edit);
        resp
    });
    let resp = inner.inner;
    let outer_rect = inner.response.rect;
    let _ = outer_rect;
    resp
}

/// Toggle switch; returns true when clicked.
pub fn switch(ui: &mut Ui, on: &mut bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(40.0, 22.0), Sense::click());
    let clicked = resp.clicked();
    if clicked {
        *on = !*on;
    }
    let (track, knob_x) = if *on {
        (theme::ACCENT, rect.right() - 11.0)
    } else {
        (Color32::from_rgb(0x2A, 0x32, 0x40), rect.left() + 11.0)
    };
    ui.painter().rect_filled(rect, CornerRadius::same(11), track);
    ui.painter().circle_filled(Pos2::new(knob_x, rect.center().y), 8.0, Color32::from_rgb(0xF4, 0xF6, 0xF9));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// Uppercase tracked section label.
pub fn section_label(ui: &mut Ui, text: &str) {
    let tracked: String = text
        .chars()
        .flat_map(|c| [c, ' '])
        .collect::<String>()
        .trim_end()
        .to_string();
    ui.label(
        egui::RichText::new(tracked.to_uppercase())
            .size(10.5)
            .color(theme::TEXT_3),
    );
}

/// Thin horizontal divider.
pub fn hairline(ui: &mut Ui, width: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::ZERO, theme::STROKE_SOFT);
}

/// Dimmed backdrop behind modals. Returns true when the backdrop was clicked.
pub fn backdrop(ui: &mut Ui) -> Response {
    let rect = ui.ctx().content_rect();
    let resp = ui.allocate_rect(rect, Sense::click());
    ui.painter().rect_filled(rect, CornerRadius::ZERO, Color32::from_black_alpha(150));
    resp
}
