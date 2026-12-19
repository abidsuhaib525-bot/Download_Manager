//! MyDLM desktop entry point.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use mydlm_app::app::App;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("MyDLM")
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([980.0, 640.0])
            .with_app_id("mydlm"),
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        "MyDLM",
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
}
