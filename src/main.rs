#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent;
mod app;
mod engine;
mod icon;
mod llm;
mod rag;
mod settings;
mod store;
mod tools;
mod update;
mod voice;
mod web;

use eframe::egui;

fn main() -> eframe::Result {
    let size = 128;
    let icon = egui::IconData {
        rgba: icon::render(size),
        width: size,
        height: size,
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Braise")
            .with_app_id("braise")
            .with_inner_size([1120.0, 780.0])
            .with_min_inner_size([640.0, 420.0])
            .with_icon(icon),
        ..Default::default()
    };
    eframe::run_native(
        "Braise",
        options,
        Box::new(|cc| Ok(Box::new(app::BraiseApp::new(cc)))),
    )
}
