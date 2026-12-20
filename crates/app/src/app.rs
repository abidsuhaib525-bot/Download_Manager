//! Main application state and window chrome.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use egui::{Align, Align2, Color32, CornerRadius, Layout, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};
use mydlm_classify::FileTypeDb;
use mydlm_core::{DownloadStatus};

use crate::client::{self, Command, EngineClient, Event};
use crate::format;
use crate::i18n::{Lang, Strings};
use crate::model::{self, Category, Filter, JobRow, SortBy, SpeedTracker};
use crate::settings::{self, Settings};
use crate::theme;
use crate::tray::{Tray, TrayEvent};
use crate::widgets::{self, Icon};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    Scheduler,
    Appearance,
    Behavior,
    Hotkeys,
}

pub struct App {
    pub db: FileTypeDb,
    pub lang: Lang,
    pub settings: Settings,
    pub client: EngineClient,
    pub tray: Option<Tray>,

    pub rows: Vec<JobRow>,
    pub connected: bool,
    pub tracker: SpeedTracker,
    pub total_bps: u64,
    pub per_job_bps: HashMap<String, u64>,
    pub last_snapshot: Option<Instant>,

    pub filter: Filter,
    pub search: String,
    pub sort: SortBy,
    pub selected: Option<String>,

    // Add-download dialog
    pub show_add: bool,
    pub add_url: String,
    pub add_dest: String,
    pub add_referer: String,
    pub add_cookie: String,
    pub add_advanced: bool,
    pub add_error: Option<String>,
    pub add_focus: bool,

    // Settings dialog
    pub show_settings: bool,
    pub draft: Settings,
    pub draft_tab: SettingsTab,
    pub draft_from: String,
    pub draft_to: String,
    pub draft_limit: String,
    pub draft_error: Option<String>,
    pub draft_saved_at: Option<Instant>,

    pub toasts: Vec<(String, Instant)>,
    pub scheduler_paused: HashSet<String>,
    last_scheduler_check: Instant,
    pub focus_search: bool,
    pub quitting: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::apply(&cc.egui_ctx);
        let settings = settings::load_default();
        let lang = Lang::from_code(&settings.language);
        let client = EngineClient::spawn(None);
        let tray = if settings.tray_enabled {
            crate::tray::start(cc.egui_ctx.clone())
        } else {
            None
        };
        Self {
            db: FileTypeDb::builtin(),
            lang,
            draft: settings.clone(),
            draft_from: settings::format_minute(settings.scheduler_start_min),
            draft_to: settings::format_minute(settings.scheduler_end_min),
            draft_limit: settings
                .speed_limit_kbps
                .map(|v| v.to_string())
                .unwrap_or_default(),
            settings,
            client,
            tray,
            rows: Vec::new(),
            connected: false,
            tracker: SpeedTracker::new(),
            total_bps: 0,
            per_job_bps: HashMap::new(),
            last_snapshot: None,
            filter: Filter::All,
            search: String::new(),
            sort: SortBy::Status,
            selected: None,
            show_add: false,
            add_url: String::new(),
            add_dest: String::new(),
            add_referer: String::new(),
            add_cookie: String::new(),
            add_advanced: false,
            add_error: None,
            add_focus: false,
            show_settings: false,
            draft_tab: SettingsTab::General,
            draft_error: None,
            draft_saved_at: None,
            toasts: Vec::new(),
            scheduler_paused: HashSet::new(),
            last_scheduler_check: Instant::now(),
            focus_search: false,
            quitting: false,
        }
    }

    pub fn strings(&self) -> Strings {
        self.lang.strings()
    }

    pub fn toast(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        if self.toasts.iter().rev().take(3).any(|(m, _)| *m == msg) {
            return;
        }
        self.toasts.push((msg, Instant::now()));
        if self.toasts.len() > 5 {
            self.toasts.remove(0);
        }
    }

    pub fn open_add_dialog(&mut self) {
        self.show_add = true;
        self.add_error = None;
        self.add_focus = true;
    }

    pub fn open_settings(&mut self) {
        self.draft = self.settings.clone();
        self.draft_from = settings::format_minute(self.settings.scheduler_start_min);
        self.draft_to = settings::format_minute(self.settings.scheduler_end_min);
        self.draft_limit = self
            .settings
            .speed_limit_kbps
            .map(|v| v.to_string())
            .unwrap_or_default();
        self.draft_error = None;
        self.draft_saved_at = None;
        self.show_settings = true;
    }

    pub fn submit_add(&mut self) {
        let url = self.add_url.trim().to_string();
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            self.add_error = Some(self.strings().invalid_url.to_string());
            return;
        }
        // Let the engine choose and reserve a unique destination when the user
        // hasn't explicitly requested a path. This avoids overwriting an existing
        // file or another queued download with the same URL-derived filename.
        let destination = if self.add_dest.trim().is_empty() {
            None
        } else {
            Some(self.add_dest.trim().to_string())
        };
        let referer = Some(self.add_referer.trim().to_string()).filter(|s| !s.is_empty());
        let cookie = Some(self.add_cookie.trim().to_string()).filter(|s| !s.is_empty());
        self.client.send(Command::Enqueue { url, destination, referer, cookie });
        self.add_url.clear();
        self.add_dest.clear();
        self.add_referer.clear();
        self.add_cookie.clear();
        self.add_error = None;
        self.show_add = false;
        self.add_advanced = false;
    }

    pub fn pause(&self, id: &str) {
        self.client.send(Command::Pause(id.to_string()));
    }
    pub fn resume(&self, id: &str) {
        self.client.send(Command::Resume(id.to_string()));
    }
    pub fn cancel(&self, id: &str) {
        self.client.send(Command::Cancel(id.to_string()));
    }

    fn handle_tray(&mut self, ctx: &egui::Context) {
        let mut events = Vec::new();
        if let Some(tray) = &self.tray {
            while let Ok(ev) = tray.events.try_recv() {
                events.push(ev);
            }
        }
        for ev in events {
            match ev {
                TrayEvent::Show => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                TrayEvent::NewDownload => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    self.open_add_dialog();
                }
                TrayEvent::Quit => {
                    self.quitting = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    fn poll_engine(&mut self, ctx: &egui::Context) {
        for ev in self.client.poll() {
            match ev {
                Event::Snapshot(snap) => {
                    let rows: Vec<JobRow> = snap
                        .jobs
                        .iter()
                        .map(|j| JobRow::from_job(&self.db, j))
                        .collect();
                    let report = self.tracker.update(&rows, Instant::now());
                    self.total_bps = report.total_bps;
                    self.per_job_bps = report.per_job;
                    self.rows = rows;
                    self.connected = snap.connected;
                    self.last_snapshot = Some(Instant::now());
                    if let Some(sel) = &self.selected {
                        if !self.rows.iter().any(|r| &r.id == sel) {
                            self.selected = None;
                        }
                    }
                }
                Event::Toast(msg) => {
                    self.toast(msg);
                    ctx.request_repaint();
                }
            }
        }
    }

    fn tick_scheduler(&mut self, ctx: &egui::Context) {
        if self.last_scheduler_check.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.last_scheduler_check = Instant::now();
        if !self.settings.scheduler_enabled {
            if !self.scheduler_paused.is_empty() {
                for id in self.scheduler_paused.drain() {
                    self.client.send(Command::Resume(id));
                }
            }
            return;
        }
        let now = ctx.input(|i| i.time);
        let secs = now.rem_euclid(86_400.0) as u32;
        let now_min = ((secs / 60) % 1440) as u16;
        let active = self.settings.scheduler_active(now_min);
        if !active {
            let ids: Vec<String> = self
                .rows
                .iter()
                .filter(|r| matches!(r.status, DownloadStatus::Downloading | DownloadStatus::Connecting))
                .map(|r| r.id.clone())
                .collect();
            for id in ids {
                self.client.send(Command::Pause(id.clone()));
                self.scheduler_paused.insert(id);
            }
        } else if !self.scheduler_paused.is_empty() {
            for id in self.scheduler_paused.drain() {
                self.client.send(Command::Resume(id));
            }
        }
    }

    fn handle_hotkeys(&mut self, ctx: &egui::Context) {
        if self.show_settings {
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
                self.show_settings = false;
            }
            return;
        }
        let modal = self.show_add;
        let (new_dl, focus_search, esc, enter) = ctx.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::CTRL, egui::Key::N),
                i.consume_key(egui::Modifiers::CTRL, egui::Key::F),
                i.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
                i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
            )
        });
        if new_dl {
            self.open_add_dialog();
        }
        if focus_search && !modal {
            self.focus_search = true;
        }
        if modal {
            if esc {
                self.show_add = false;
                self.add_error = None;
            }
            if enter {
                self.submit_add();
            }
            return;
        }
        if esc {
            self.search.clear();
        }
        let (space, delete) = ctx.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, egui::Key::Space),
                i.consume_key(egui::Modifiers::NONE, egui::Key::Delete),
            )
        });
        if let Some(id) = self.selected.clone() {
            if let Some(row) = self.rows.iter().find(|r| r.id == id) {
                if space {
                    match row.status {
                        DownloadStatus::Paused | DownloadStatus::Failed | DownloadStatus::Cancelled => {
                            self.client.send(Command::Resume(id.clone()))
                        }
                        DownloadStatus::Downloading | DownloadStatus::Connecting | DownloadStatus::Queued | DownloadStatus::Muxing => {
                            self.client.send(Command::Pause(id.clone()))
                        }
                        DownloadStatus::Completed => {}
                    }
                }
                if delete {
                    self.client.send(Command::Cancel(id.clone()));
                }
            }
        }
    }

    fn sidebar(&mut self, ui: &mut Ui) {
        let s = self.strings();
        ui.add_space(4.0);
        // Brand lockup.
        ui.horizontal(|ui| {
            let (tile, _) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::hover());
            ui.painter().rect_filled(tile, CornerRadius::same(10), theme::ACCENT);
            let ir = Rect::from_center_size(tile.center(), Vec2::splat(20.0));
            widgets::paint_icon(ui, ir, Icon::Download, theme::ACCENT_INK, 2.2);
            ui.add_space(6.0);
            ui.vertical(|ui| {
                ui.add_space(1.0);
                ui.label(RichText::new(s.app_title).size(18.0).strong().color(theme::TEXT));
                ui.add_space(-2.0);
                let sub: String = "DOWNLOAD MANAGER".chars().flat_map(|c| [c, '\u{2009}']).collect();
                ui.label(RichText::new(sub.trim_end()).size(9.0).color(theme::TEXT_3));
            });
        });
        ui.add_space(22.0);
        widgets::section_label(ui, s.library);
        ui.add_space(2.0);

        let counts: Vec<usize> = [
            Filter::All,
            Filter::Downloading,
            Filter::Completed,
            Filter::Paused,
            Filter::Failed,
            Filter::Video,
            Filter::Audio,
            Filter::Documents,
            Filter::Archives,
            Filter::Programs,
            Filter::Other,
        ]
        .into_iter()
        .map(|f| self.rows.iter().filter(|r| f.accepts(r)).count())
        .collect();
        let entries: [(Filter, &'static str, u8); 5] = [
            (Filter::All, s.all, 0),
            (Filter::Downloading, s.downloading, 1),
            (Filter::Completed, s.completed, 2),
            (Filter::Paused, s.paused, 3),
            (Filter::Failed, s.failed, 4),
        ];
        for (i, (f, label, tone)) in entries.into_iter().enumerate() {
            let dot = match tone {
                1 => theme::ACCENT,
                2 => theme::GREEN,
                3 => theme::TEXT_2,
                4 => theme::RED,
                _ => theme::TEXT_3,
            };
            if self.nav_item(ui, f == self.filter, label, counts[i], Some(dot)) {
                self.filter = f;
            }
        }

        ui.add_space(16.0);
        widgets::section_label(ui, s.status);
        ui.add_space(2.0);
        let cats: [(Filter, &'static str, u8); 6] = [
            (Filter::Video, s.video, 0),
            (Filter::Audio, s.audio, 1),
            (Filter::Documents, s.documents, 2),
            (Filter::Archives, s.archives, 3),
            (Filter::Programs, s.programs, 4),
            (Filter::Other, s.other, 5),
        ];
        for (i, (f, label, tone)) in cats.into_iter().enumerate() {
            let dot = match tone {
                0 => theme::VIOLET,
                1 => Color32::from_rgb(0x38, 0xBD, 0xF8),
                2 => theme::BLUE,
                3 => theme::ACCENT,
                4 => theme::GREEN,
                _ => theme::TEXT_3,
            };
            if self.nav_item(ui, f == self.filter, label, counts[i + 5], Some(dot)) {
                self.filter = f;
            }
        }

        // Bottom-anchored settings + engine status.
        ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
            ui.add_space(2.0);
            let (dot, label) = if self.connected {
                (theme::GREEN, s.engine_online)
            } else {
                (theme::RED, s.engine_offline)
            };
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::new(10.0, 18.0), Sense::hover());
                ui.painter().circle_filled(r.center(), 3.5, dot);
                ui.label(RichText::new(label).size(12.0).color(theme::TEXT_2));
            });
            ui.add_space(8.0);
            if self.nav_item_simple(ui, self.show_settings, s.settings, Some(Icon::Settings)) {
                self.open_settings();
            }
        });
    }

    fn nav_item(&mut self, ui: &mut Ui, active: bool, label: &str, count: usize, dot: Option<Color32>) -> bool {
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::click());
        if active {
            ui.painter().rect_filled(rect, CornerRadius::same(8), Color32::from_rgb(0x1C, 0x22, 0x2C));
        } else if resp.hovered() {
            ui.painter().rect_filled(rect, CornerRadius::same(8), Color32::from_rgb(0x15, 0x1A, 0x22));
        }
        let text_color = if active { theme::TEXT } else { theme::TEXT_2 };
        if let Some(dot) = dot {
            let cx = rect.left() + 14.0;
            if active {
                ui.painter().circle_filled(Pos2::new(cx, rect.center().y), 3.5, dot);
            } else {
                ui.painter().circle_stroke(Pos2::new(cx, rect.center().y), 3.0, Stroke::new(1.4, dot));
            }
        }
        ui.painter().text(
            Pos2::new(rect.left() + 28.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(13.5),
            text_color,
        );
        if count > 0 {
            ui.painter().text(
                Pos2::new(rect.right() - 10.0, rect.center().y),
                Align2::RIGHT_CENTER,
                count.to_string(),
                egui::FontId::proportional(11.5),
                if active { theme::ACCENT } else { theme::TEXT_3 },
            );
        }
        resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
    }

    fn nav_item_simple(&mut self, ui: &mut Ui, active: bool, label: &str, icon: Option<Icon>) -> bool {
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::click());
        if active {
            ui.painter().rect_filled(rect, CornerRadius::same(8), Color32::from_rgb(0x1C, 0x22, 0x2C));
        } else if resp.hovered() {
            ui.painter().rect_filled(rect, CornerRadius::same(8), Color32::from_rgb(0x15, 0x1A, 0x22));
        }
        let color = if active { theme::TEXT } else { theme::TEXT_2 };
        if let Some(icon) = icon {
            let ir = Rect::from_min_size(Pos2::new(rect.left() + 8.0, rect.center().y - 9.0), Vec2::splat(18.0));
            widgets::paint_icon(ui, ir, icon, color, 1.6);
        }
        ui.painter().text(
            Pos2::new(rect.left() + 34.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(13.5),
            color,
        );
        resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
    }

    fn filter_title(&self) -> &'static str {
        let s = self.strings();
        match self.filter {
            Filter::All => s.all,
            Filter::Downloading => s.downloading,
            Filter::Completed => s.completed,
            Filter::Paused => s.paused,
            Filter::Failed => s.failed,
            Filter::Video => s.video,
            Filter::Audio => s.audio,
            Filter::Documents => s.documents,
            Filter::Archives => s.archives,
            Filter::Programs => s.programs,
            Filter::Other => s.other,
        }
    }

    fn header(&mut self, ui: &mut Ui) {
        let s = self.strings();
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new(self.filter_title()).size(24.0).strong().color(theme::TEXT));
                let visible = model::visible_rows(&self.rows, self.filter, &self.search, self.sort).len();
                let active = self.rows.iter().filter(|r| model::Filter::is_active_status(r.status)).count();
                let sub = format!("{visible} {} · {active} {}", s.items, s.active);
                ui.label(RichText::new(sub).size(12.5).color(theme::TEXT_3));
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::primary_button(ui, s.new_download, Some(Icon::Plus)).clicked() {
                    self.open_add_dialog();
                }
                ui.add_space(4.0);
                let has_paused = self.rows.iter().any(|row| row.status == DownloadStatus::Paused);
                let has_active = self.rows.iter().any(|row| model::Filter::is_active_status(row.status));
                if widgets::icon_button(ui, Icon::Play, "Resume all", theme::GREEN, has_paused).clicked() {
                    for row in self.rows.iter().filter(|row| row.status == DownloadStatus::Paused) {
                        self.resume(&row.id);
                    }
                }
                if widgets::icon_button(ui, Icon::Pause, "Pause all", theme::TEXT_2, has_active).clicked() {
                    for row in self.rows.iter().filter(|row| model::Filter::is_active_status(row.status)) {
                        self.pause(&row.id);
                    }
                }
                ui.add_space(4.0);
                let resp = widgets::text_field_with(
                    ui,
                    egui::Id::unique("search-field"),
                    &mut self.search,
                    s.search_hint,
                    220.0,
                    Some(Icon::Search),
                );
                if self.focus_search {
                    resp.request_focus();
                    self.focus_search = false;
                }
            });
        });
    }

    fn metrics(&mut self, ui: &mut Ui) {
        let s = self.strings();
        let active = self.rows.iter().filter(|r| model::Filter::is_active_status(r.status)).count();
        let eta = self
            .rows
            .iter()
            .filter(|r| model::Filter::is_active_status(r.status))
            .filter_map(|r| {
                let bps = self.per_job_bps.get(&r.id).copied().unwrap_or(0);
                format::eta_seconds(r.done, r.total, bps)
            })
            .max();
        let eta_text = eta.map(format::format_eta).unwrap_or_else(|| "—".to_string());

        ui.horizontal(|ui| {
            self.metric(ui, s.speed, &format::format_speed(self.total_bps));
            self.metric_divider(ui);
            self.metric(ui, s.active, &active.to_string());
            self.metric_divider(ui);
            self.metric(ui, s.eta, &eta_text);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                self.sort_menu(ui);
            });
        });
    }

    fn metric(&self, ui: &mut Ui, label: &str, value: &str) {
        ui.label(RichText::new(label.to_uppercase()).size(10.0).color(theme::TEXT_3));
        ui.add_space(2.0);
        ui.label(RichText::new(value).size(14.0).strong().color(theme::TEXT));
    }

    fn metric_divider(&self, ui: &mut Ui) {
        ui.add_space(10.0);
        let (r, _) = ui.allocate_exact_size(Vec2::new(1.0, 22.0), Sense::hover());
        ui.painter().rect_filled(r, CornerRadius::ZERO, theme::STROKE_SOFT);
        ui.add_space(10.0);
    }

    fn sort_menu(&mut self, ui: &mut Ui) {
        let s = self.strings();
        let current = match self.sort {
            SortBy::Name => s.sort_name,
            SortBy::Size => s.sort_size,
            SortBy::Progress => s.sort_progress,
            SortBy::Status => s.sort_status,
        };
        egui::ComboBox::from_id_salt("sort-by")
            .selected_text(RichText::new(format!("{}: {current}", s.sort_by)).size(12.5).color(theme::TEXT_2))
            .width(132.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.sort, SortBy::Status, s.sort_status);
                ui.selectable_value(&mut self.sort, SortBy::Name, s.sort_name);
                ui.selectable_value(&mut self.sort, SortBy::Size, s.sort_size);
                ui.selectable_value(&mut self.sort, SortBy::Progress, s.sort_progress);
            });
    }

    fn status_style(&self, status: DownloadStatus) -> (&'static str, Color32) {
        let s = self.strings();
        match status {
            DownloadStatus::Queued => (s.queued, theme::TEXT_2),
            DownloadStatus::Connecting => (s.connecting, theme::BLUE),
            DownloadStatus::Downloading => (s.downloading, theme::ACCENT),
            DownloadStatus::Paused => (s.paused, theme::TEXT_2),
            DownloadStatus::Muxing => (s.muxing, theme::VIOLET),
            DownloadStatus::Completed => (s.completed_label, theme::GREEN),
            DownloadStatus::Failed => (s.failed, theme::RED),
            DownloadStatus::Cancelled => (s.cancelled, theme::TEXT_3),
        }
    }

    fn content(&mut self, ui: &mut Ui) {
        let visible = model::visible_rows(&self.rows, self.filter, &self.search, self.sort);
        if visible.is_empty() {
            self.empty_state(ui);
            return;
        }
        let mut actions: Vec<RowAction> = Vec::new();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(2.0);
                for row in &visible {
                    self.job_row(ui, row, &mut actions);
                    ui.add_space(8.0);
                }
                ui.add_space(8.0);
            });
        for action in actions {
            match action {
                RowAction::Select(id) => self.selected = Some(id),
                RowAction::Pause(id) => self.pause(&id),
                RowAction::Resume(id) => self.resume(&id),
                RowAction::Cancel(id) => self.cancel(&id),
                RowAction::Retry { id, url, destination, resume_existing } => {
                    if resume_existing {
                        self.resume(&id);
                    } else {
                        self.client.send(Command::Enqueue {
                            url,
                            destination: Some(destination),
                            referer: None,
                            cookie: None,
                        });
                    }
                }
                RowAction::OpenFolder(path) => client::open_folder(&path),
            }
        }
    }

    fn job_row(&self, ui: &mut Ui, row: &JobRow, actions: &mut Vec<RowAction>) {
        let s = self.strings();
        let width = ui.available_width();
        let height = 78.0;
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
        let selected = self.selected.as_deref() == Some(row.id.as_str());
        let fill = if selected {
            Color32::from_rgb(0x1B, 0x21, 0x2B)
        } else if resp.hovered() {
            theme::CARD_HOVER
        } else {
            theme::CARD
        };
        let stroke = if selected { theme::tint(theme::ACCENT, 150) } else { theme::STROKE_SOFT };
        ui.painter().rect(
            rect,
            CornerRadius::same(12),
            fill,
            Stroke::new(1.0, stroke),
            egui::StrokeKind::Inside,
        );
        if resp.clicked() {
            actions.push(RowAction::Select(row.id.clone()));
        }

        let inner = rect.shrink2(Vec2::new(14.0, 11.0));
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::left_to_right(Align::Center)),
        );
        let ui = &mut child;

        // File-type tile.
        let cat_color = category_color(row.category);
        let (tile, _) = ui.allocate_exact_size(Vec2::splat(44.0), Sense::hover());
        ui.painter().rect_filled(tile, CornerRadius::same(10), theme::tint(cat_color, 28));
        let badge = extension_badge(&row.filename);
        ui.painter().text(
            tile.center(),
            Align2::CENTER_CENTER,
            badge,
            egui::FontId::proportional(11.0),
            cat_color,
        );
        ui.add_space(12.0);

        let progress_w = 224.0;
        let right_w = 190.0;
        let name_w = (ui.available_width() - progress_w - right_w - 36.0).max(120.0);

        // Name + subtitle.
        ui.allocate_ui_with_layout(Vec2::new(name_w, 54.0), Layout::top_down(Align::LEFT), |ui| {
            ui.add_space(3.0);
            ui.set_max_width(name_w);
            ui.add(
                egui::Label::new(RichText::new(&row.filename).size(14.5).strong().color(theme::TEXT))
                    .truncate(),
            );
            ui.add_space(1.0);
            let detail = match row.status {
                DownloadStatus::Completed => match row.total {
                    Some(t) => format_bytes_pair(t),
                    None => format::parent_dir(&row.destination),
                },
                DownloadStatus::Failed => row.error.clone().unwrap_or_else(|| s.failed.to_string()),
                DownloadStatus::Paused | DownloadStatus::Cancelled => match row.total {
                    Some(t) => format!("{} / {}", format::format_bytes(row.done), format::format_bytes(t)),
                    None => format::format_bytes(row.done),
                },
                _ => match row.total {
                    Some(t) => format!("{} / {}", format::format_bytes(row.done), format::format_bytes(t)),
                    None => format::format_bytes(row.done),
                },
            };
            let sub = if row.host.is_empty() { detail } else { format!("{}  ·  {}", row.host, detail) };
            ui.add(
                egui::Label::new(RichText::new(sub).size(11.5).color(theme::TEXT_3)).truncate(),
            );
        });
        ui.add_space(10.0);

        // Progress column.
        let color = status_color(row.status);
        ui.allocate_ui_with_layout(Vec2::new(progress_w, 48.0), Layout::top_down(Align::LEFT), |ui| {
            ui.add_space(2.0);
            let fraction = match row.status {
                DownloadStatus::Completed => Some(1.0),
                DownloadStatus::Failed | DownloadStatus::Cancelled => Some(row.fraction().unwrap_or(0.0)),
                _ => row.fraction(),
            };
            widgets::progress_bar(ui, progress_w - 16.0, fraction, color, 6.0);
            ui.add_space(3.0);
            let mut parts: Vec<String> = Vec::new();
            let pct = row.percent_label();
            if !pct.is_empty() {
                parts.push(pct);
            }
            let bps = self.per_job_bps.get(&row.id).copied().unwrap_or(0);
            if model::Filter::is_active_status(row.status) && bps > 0 {
                parts.push(format::format_speed(bps));
                if let Some(eta) = format::eta_seconds(row.done, row.total, bps) {
                    parts.push(format!("{} left", format::format_eta(eta)));
                }
            } else if matches!(row.status, DownloadStatus::Queued | DownloadStatus::Connecting) {
                parts.push(s.engine_waiting.to_string());
            }
            let line = parts.join("  ·  ");
            if !line.is_empty() {
                ui.add(egui::Label::new(RichText::new(line).size(11.5).color(theme::TEXT_3)).truncate());
            }
        });

        // Right cluster: status pill + actions on one centered row.
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(right_w, 40.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    let (label, pc) = self.status_style(row.status);
                    widgets::pill(ui, label, pc);
                    ui.add_space(8.0);
                    match row.status {
                        DownloadStatus::Downloading | DownloadStatus::Connecting | DownloadStatus::Queued | DownloadStatus::Muxing => {
                            if widgets::icon_button(ui, Icon::Pause, s.pause, theme::ACCENT, true).clicked() {
                                actions.push(RowAction::Pause(row.id.clone()));
                            }
                            if widgets::icon_button(ui, Icon::Close, s.remove, theme::RED, true).clicked() {
                                actions.push(RowAction::Cancel(row.id.clone()));
                            }
                        }
                        DownloadStatus::Paused => {
                            if widgets::icon_button(ui, Icon::Play, s.resume, theme::GREEN, true).clicked() {
                                actions.push(RowAction::Resume(row.id.clone()));
                            }
                            if widgets::icon_button(ui, Icon::Close, s.remove, theme::RED, true).clicked() {
                                actions.push(RowAction::Cancel(row.id.clone()));
                            }
                        }
                        DownloadStatus::Failed | DownloadStatus::Cancelled => {
                            if widgets::icon_button(ui, Icon::Play, s.retry, theme::GREEN, true).clicked() {
                                actions.push(RowAction::Retry {
                                    id: row.id.clone(),
                                    url: row.url.clone(),
                                    destination: row.destination.clone(),
                                    resume_existing: row.status == DownloadStatus::Failed,
                                });
                            }
                            if widgets::icon_button(ui, Icon::Trash, s.remove, theme::RED, true).clicked() {
                                actions.push(RowAction::Cancel(row.id.clone()));
                            }
                        }
                        DownloadStatus::Completed => {
                            if widgets::icon_button(ui, Icon::Folder, s.open_folder, theme::TEXT, true).clicked() {
                                actions.push(RowAction::OpenFolder(row.destination.clone()));
                            }
                        }
                    }
                },
            );
        });
    }

    fn empty_state(&mut self, ui: &mut Ui) {
        let s = self.strings();
        let searching = !self.search.trim().is_empty() || self.filter != Filter::All;
        let (title, hint) = if searching {
            (s.no_matches_title, s.no_matches_hint)
        } else {
            (s.no_downloads_title, s.no_downloads_hint)
        };
        let avail = ui.available_size();
        ui.allocate_ui_with_layout(avail, Layout::top_down(Align::Center), |ui| {
            ui.add_space((avail.y * 0.24).max(40.0));
            let (circle, _) = ui.allocate_exact_size(Vec2::splat(64.0), Sense::hover());
            ui.painter().rect_filled(circle, CornerRadius::same(20), theme::CARD);
            let ir = Rect::from_center_size(circle.center(), Vec2::splat(28.0));
            widgets::paint_icon(ui, ir, Icon::Download, theme::TEXT_3, 1.8);
            ui.add_space(16.0);
            ui.label(RichText::new(title).size(17.0).strong().color(theme::TEXT));
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(RichText::new(hint).size(13.0).color(theme::TEXT_3)).wrap(),
            );
            if !searching {
                ui.add_space(16.0);
                if widgets::primary_button(ui, s.new_download, Some(Icon::Plus)).clicked() {
                    self.open_add_dialog();
                }
            }
        });
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        let s = self.strings();
        ui.horizontal(|ui| {
            let (dot, _) = ui.allocate_exact_size(Vec2::new(10.0, 18.0), Sense::hover());
            let color = if self.connected { theme::GREEN } else { theme::RED };
            ui.painter().circle_filled(dot.center(), 3.0, color);
            ui.label(
                RichText::new(if self.connected { s.engine_online } else { s.engine_offline })
                    .size(11.5)
                    .color(theme::TEXT_3),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(format!("{} {}", self.rows.len(), s.items))
                        .size(11.5)
                        .color(theme::TEXT_3),
                );
            });
        });
    }

    fn toasts(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        self.toasts.retain(|(_, t)| now.duration_since(*t) < Duration::from_secs(4));
        if self.toasts.is_empty() {
            return;
        }
        let screen = ctx.content_rect();
        egui::Area::new(egui::Id::unique("toasts"))
            .order(egui::Order::Foreground)
            .fixed_pos(Pos2::new(screen.right() - 380.0, screen.bottom() - 70.0 - self.toasts.len() as f32 * 46.0))
            .interactable(false)
            .show(ctx, |ui| {
                for (msg, _) in &self.toasts {
                    egui::Frame::new()
                        .fill(theme::CARD_HOVER)
                        .stroke(Stroke::new(1.0, theme::STROKE))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(egui::Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            ui.set_max_width(340.0);
                            ui.add(
                                egui::Label::new(RichText::new(msg).size(12.5).color(theme::TEXT)).wrap(),
                            );
                        });
                    ui.add_space(6.0);
                }
            });
    }
}

enum RowAction {
    Select(String),
    Pause(String),
    Resume(String),
    Cancel(String),
    Retry {
        id: String,
        url: String,
        destination: String,
        resume_existing: bool,
    },
    OpenFolder(String),
}

fn status_color(status: DownloadStatus) -> Color32 {
    match status {
        DownloadStatus::Queued => theme::TEXT_2,
        DownloadStatus::Connecting => theme::BLUE,
        DownloadStatus::Downloading => theme::ACCENT,
        DownloadStatus::Paused => theme::TEXT_2,
        DownloadStatus::Muxing => theme::VIOLET,
        DownloadStatus::Completed => theme::GREEN,
        DownloadStatus::Failed => theme::RED,
        DownloadStatus::Cancelled => theme::TEXT_3,
    }
}

fn category_color(category: Category) -> Color32 {
    match category {
        Category::Video => theme::VIOLET,
        Category::Audio => Color32::from_rgb(0x38, 0xBD, 0xF8),
        Category::Image => Color32::from_rgb(0xF4, 0x72, 0xB6),
        Category::Document => theme::BLUE,
        Category::Archive => theme::ACCENT,
        Category::Program => theme::GREEN,
        Category::Data | Category::Other => theme::TEXT_2,
    }
}

fn extension_badge(filename: &str) -> String {
    let ext = std::path::Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    if ext.is_empty() {
        "FILE".to_string()
    } else {
        ext.chars().take(4).collect::<String>().to_uppercase()
    }
}

fn format_bytes_pair(total: u64) -> String {
    format::format_bytes(total)
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.handle_tray(&ctx);
        self.poll_engine(&ctx);
        self.tick_scheduler(&ctx);
        self.handle_hotkeys(&ctx);

        // Close-to-tray: hide instead of exit when the tray owns the process.
        if ctx.input(|i| i.viewport().close_requested())
            && !self.quitting
            && self.settings.minimize_to_tray
            && self.tray.is_some()
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }

        egui::Panel::left("sidebar")
            .exact_size(232.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(theme::SIDEBAR)
                    .inner_margin(egui::Margin::symmetric(14, 18)),
            )
            .show(ui, |ui| self.sidebar(ui));

        egui::Panel::bottom("statusbar")
            .exact_size(32.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(theme::SIDEBAR)
                    .inner_margin(egui::Margin::symmetric(18, 7)),
            )
            .show(ui, |ui| self.status_bar(ui));

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(theme::BG)
                    .inner_margin(egui::Margin::symmetric(24, 20)),
            )
            .show(ui, |ui| {
                self.header(ui);
                ui.add_space(12.0);
                self.metrics(ui);
                ui.add_space(14.0);
                self.content(ui);
            });

        if self.show_add {
            self.add_download_dialog(&ctx);
        }
        if self.show_settings {
            self.settings_dialog(&ctx);
        }
        self.toasts(&ctx);

        ctx.request_repaint_after(Duration::from_millis(500));
    }
}
