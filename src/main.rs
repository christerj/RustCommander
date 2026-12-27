// Hides the console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod batch_rename;
mod compare;
mod fast_copy;
mod file_ops;
mod filter;
mod i18n;
mod name_index;
mod pane;
mod places;
mod shell_menu;

use app::CommanderApp;
use eframe::egui;

fn load_app_icon() -> egui::IconData {
    egui::IconData {
        rgba: include_bytes!("../assets/icon_64.rgba").to_vec(),
        width: 64,
        height: 64,
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Rust Commander")
            .with_icon(load_app_icon())
            .with_inner_size([1180.0, 720.0])
            .with_min_inner_size([760.0, 460.0]),
        ..Default::default()
    };

    eframe::run_native(
        "Rust Commander",
        options,
        Box::new(|cc| Ok(Box::new(CommanderApp::new(cc)))),
    )
}
