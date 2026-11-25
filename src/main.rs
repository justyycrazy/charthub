//! ChartHub —— 原生桌面行情图表工具（eframe / egui 自绘）。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod charts;
mod data;
mod hash;
mod model;
mod state;
mod theme;
mod ui;

use eframe::NativeOptions;
use egui::ViewportBuilder;

fn main() -> eframe::Result {
    let options = NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title("ChartHub")
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([1080.0, 680.0]),
        system_font_fallback: true,
        ..Default::default()
    };
    eframe::run_native(
        "ChartHub",
        options,
        Box::new(|cc| {
            theme::apply(&cc.egui_ctx);
            Ok(Box::new(app::ChartHubApp::new(cc)))
        }),
    )
}
