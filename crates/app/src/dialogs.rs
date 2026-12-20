//! Modal dialogs: Add Download and Settings.

use egui::{Align, Color32, CornerRadius, Layout, RichText, Sense, Vec2};

use crate::app::{App, SettingsTab};
use crate::i18n::Lang;
use crate::settings;
use crate::theme;
use crate::widgets::{self, Icon};

impl App {
    pub fn add_download_dialog(&mut self, ctx: &egui::Context) {
        let s = self.strings();
        let resp = egui::Modal::new(egui::Id::unique("add-download-modal"))
            .backdrop_color(Color32::from_black_alpha(150))
            .frame(theme::modal_frame())
            .show(ctx, |ui| {
                ui.set_width(500.0);
                ui.label(RichText::new(s.add_download).size(20.0).strong().color(theme::TEXT));
                ui.add_space(2.0);
                ui.label(
                    RichText::new(format!("{} · {}", s.app_title, s.app_subtitle))
                        .size(12.0)
                        .color(theme::TEXT_3),
                );
                ui.add_space(18.0);

                field_label(ui, s.url_label);
                let width = ui.available_width();
                let url_resp = widgets::text_field_with(
                    ui,
                    egui::Id::unique("add-url"),
                    &mut self.add_url,
                    s.url_placeholder,
                    width,
                    None,
                );
                if self.add_focus {
                    url_resp.request_focus();
                    self.add_focus = false;
                }
                ui.add_space(12.0);

                field_label(ui, s.save_to_label);
                let hint = self.settings.download_dir.clone();
                widgets::text_field(ui, egui::Id::unique("add-dest"), &mut self.add_dest, &hint, width);
                ui.add_space(10.0);

                let adv_label = if self.add_advanced {
                    format!("▾  {} ({})", s.optional, s.referer_label)
                } else {
                    format!("▸  {} ({})", s.referer_label, s.optional)
                };
                if ui
                    .add(
                        egui::Label::new(RichText::new(adv_label).size(12.0).color(theme::TEXT_2))
                            .sense(Sense::click()),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    self.add_advanced = !self.add_advanced;
                }
                if self.add_advanced {
                    ui.add_space(8.0);
                    field_label(ui, s.referer_label);
                    widgets::text_field(
                        ui,
                        egui::Id::unique("add-referer"),
                        &mut self.add_referer,
                        "https://example.com/page",
                        width,
                    );
                    ui.add_space(10.0);
                    field_label(ui, s.cookies_label);
                    widgets::text_field(
                        ui,
                        egui::Id::unique("add-cookie"),
                        &mut self.add_cookie,
                        "name=value; other=value",
                        width,
                    );
                }

                if let Some(err) = &self.add_error {
                    ui.add_space(10.0);
                    ui.label(RichText::new(err).size(12.5).color(theme::RED));
                }
                ui.add_space(20.0);
                widgets::hairline(ui, ui.available_width());
                ui.add_space(12.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::primary_button(ui, s.download, Some(Icon::Download)).clicked() {
                        self.submit_add();
                    }
                    ui.add_space(6.0);
                    if widgets::ghost_button(ui, s.cancel).clicked() {
                        self.show_add = false;
                        self.add_error = None;
                    }
                });
            });
        // Click outside closes the dialog.
        if resp.should_close() {
            self.show_add = false;
            self.add_error = None;
        }
    }

    pub fn settings_dialog(&mut self, ctx: &egui::Context) {
        let s = self.strings();
        let resp = egui::Modal::new(egui::Id::unique("settings-modal"))
            .backdrop_color(Color32::from_black_alpha(150))
            .frame(theme::modal_frame())
            .show(ctx, |ui| {
                ui.set_width(620.0);
                ui.label(RichText::new(s.settings).size(20.0).strong().color(theme::TEXT));
                ui.add_space(12.0);

                // Tab strip.
                ui.horizontal(|ui| {
                    let tabs: [(SettingsTab, &'static str); 5] = [
                        (SettingsTab::General, s.general),
                        (SettingsTab::Scheduler, s.scheduler),
                        (SettingsTab::Appearance, s.appearance),
                        (SettingsTab::Behavior, s.behavior),
                        (SettingsTab::Hotkeys, s.hotkeys),
                    ];
                    for (tab, label) in tabs {
                        if tab_button(ui, self.draft_tab == tab, label) {
                            self.draft_tab = tab;
                        }
                    }
                });
                ui.add_space(6.0);
                widgets::hairline(ui, ui.available_width());
                ui.add_space(14.0);

                let content_height = 292.0;
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), content_height),
                    Layout::top_down(Align::LEFT),
                    |ui| match self.draft_tab {
                        SettingsTab::General => self.settings_general(ui),
                        SettingsTab::Scheduler => self.settings_scheduler(ui),
                        SettingsTab::Appearance => self.settings_appearance(ui),
                        SettingsTab::Behavior => self.settings_behavior(ui),
                        SettingsTab::Hotkeys => self.settings_hotkeys(ui),
                    },
                );

                if let Some(err) = &self.draft_error {
                    ui.add_space(6.0);
                    ui.label(RichText::new(err).size(12.5).color(theme::RED));
                }
                ui.add_space(12.0);
                widgets::hairline(ui, ui.available_width());
                ui.add_space(12.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::primary_button(ui, s.apply, None).clicked() {
                        self.apply_settings();
                    }
                    ui.add_space(6.0);
                    if widgets::ghost_button(ui, s.cancel).clicked() {
                        self.show_settings = false;
                    }
                });
            });
        if resp.should_close() {
            self.show_settings = false;
        }
    }

    fn settings_general(&mut self, ui: &mut egui::Ui) {
        let s = self.strings();
        let width = ui.available_width();
        field_label(ui, s.download_folder);
        widgets::text_field(
            ui,
            egui::Id::unique("settings-dir"),
            &mut self.draft.download_dir,
            &settings::default_download_dir(),
            width,
        );
        ui.add_space(16.0);

        let concurrency_text = self.draft.concurrency.to_string();
        slider_row(
            ui,
            s.concurrency,
            &mut self.draft.concurrency,
            1..=16,
            concurrency_text,
        );
        ui.add_space(10.0);
        let segments_text = self.draft.segments.to_string();
        slider_row(
            ui,
            s.segments,
            &mut self.draft.segments,
            1..=16,
            segments_text,
        );
        ui.add_space(16.0);
        field_label(ui, &format!("{} (KB/s, {} = {})", s.speed_limit, s.optional, s.unlimited));
        widgets::text_field(
            ui,
            egui::Id::unique("settings-limit"),
            &mut self.draft_limit,
            s.unlimited,
            200.0,
        );
    }

    fn settings_scheduler(&mut self, ui: &mut egui::Ui) {
        let s = self.strings();
        ui.horizontal(|ui| {
            widgets::switch(ui, &mut self.draft.scheduler_enabled);
            ui.add_space(4.0);
            ui.label(RichText::new(s.scheduler_enable).size(14.0).color(theme::TEXT));
        });
        ui.add_space(18.0);
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                field_label(ui, s.from);
                widgets::text_field(ui, egui::Id::unique("sched-from"), &mut self.draft_from, "22:00", 120.0);
            });
            ui.add_space(16.0);
            ui.vertical(|ui| {
                field_label(ui, s.to);
                widgets::text_field(ui, egui::Id::unique("sched-to"), &mut self.draft_to, "06:00", 120.0);
            });
        });
        ui.add_space(16.0);
        ui.label(
            RichText::new("22:00 → 06:00")
                .size(12.0)
                .color(theme::TEXT_3),
        );
    }

    fn settings_appearance(&mut self, ui: &mut egui::Ui) {
        let s = self.strings();
        let width = ui.available_width();
        field_label(ui, s.language);
        egui::ComboBox::from_id_salt("settings-language")
            .selected_text(RichText::new(&self.draft.language).size(14.0).color(theme::TEXT))
            .width(width.min(260.0))
            .show_ui(ui, |ui| {
                for lang in [Lang::English, Lang::RomanUrdu] {
                    ui.selectable_value(
                        &mut self.draft.language,
                        lang.code().to_string(),
                        lang.code(),
                    );
                }
            });
        ui.add_space(18.0);
        ui.label(RichText::new("Ink dark").size(13.0).color(theme::TEXT_2));
        ui.label(RichText::new("Signal amber accent").size(12.0).color(theme::TEXT_3));
    }

    fn settings_behavior(&mut self, ui: &mut egui::Ui) {
        let s = self.strings();
        ui.horizontal(|ui| {
            widgets::switch(ui, &mut self.draft.minimize_to_tray);
            ui.add_space(4.0);
            ui.label(RichText::new(s.close_to_tray).size(14.0).color(theme::TEXT));
        });
        let _ = s;
    }

    fn settings_hotkeys(&mut self, ui: &mut egui::Ui) {
        let s = self.strings();
        ui.add(
            egui::Label::new(RichText::new(s.hotkeys_body).size(13.5).color(theme::TEXT_2)).wrap(),
        );
    }

    fn apply_settings(&mut self) {
        let s = self.strings();
        let from = settings::parse_minute(&self.draft_from);
        let to = settings::parse_minute(&self.draft_to);
        if from.is_none() || to.is_none() {
            self.draft_error = Some("Use HH:MM for the scheduler window (00:00 – 23:59).".to_string());
            return;
        }
        let limit = if self.draft_limit.trim().is_empty() {
            None
        } else {
            match self.draft_limit.trim().parse::<u64>() {
                Ok(v) if v > 0 => Some(v),
                _ => {
                    self.draft_error = Some("Speed limit must be a positive number of KB/s, or blank.".to_string());
                    return;
                }
            }
        };
        let mut next = self.draft.clone();
        next.scheduler_start_min = from.unwrap_or(0);
        next.scheduler_end_min = to.unwrap_or(0);
        next.speed_limit_kbps = limit;
        let next = next.sanitized();
        if let Err(e) = settings::save_default(&next) {
            self.draft_error = Some(format!("Could not save settings: {e}"));
            return;
        }
        self.lang = Lang::from_code(&next.language);
        self.client.send(crate::client::Command::Configure {
            concurrency: next.concurrency,
            segments: next.segments,
            speed_limit_bps: next
                .speed_limit_kbps
                .map(|kbps| kbps.saturating_mul(1024)),
            download_dir: next.download_dir.clone(),
        });
        self.settings = next;
        self.show_settings = false;
        self.draft_error = None;
        self.toast(s.saved);
    }
}

fn field_label(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(12.0).color(theme::TEXT_2));
    ui.add_space(4.0);
}

fn tab_button(ui: &mut egui::Ui, active: bool, label: &str) -> bool {
    let font = egui::FontId::proportional(13.5);
    let galley = ui.painter().layout_no_wrap(label.to_string(), font.clone(), if active { theme::TEXT } else { theme::TEXT_2 });
    let width = galley.size().x + 20.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 34.0), Sense::click());
    let color = if active {
        theme::TEXT
    } else if resp.hovered() {
        theme::TEXT
    } else {
        theme::TEXT_2
    };
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, label, font, color);
    if active {
        let line = egui::Rect::from_min_size(
            egui::Pos2::new(rect.left() + 8.0, rect.bottom() - 3.0),
            Vec2::new(rect.width() - 16.0, 2.0),
        );
        ui.painter().rect_filled(line, CornerRadius::same(1), theme::ACCENT);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

fn slider_row(ui: &mut egui::Ui, label: &str, value: &mut u32, range: std::ops::RangeInclusive<u32>, text: String) {
    ui.label(RichText::new(label).size(12.0).color(theme::TEXT_2));
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().slider_width = 360.0;
        ui.add(egui::Slider::new(value, range).show_value(false));
        ui.add_space(8.0);
        ui.label(RichText::new(text).size(13.5).strong().color(theme::TEXT));
    });
}
