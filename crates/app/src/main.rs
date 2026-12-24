#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use astrodesk::{capture, config::Config, system, ui};

fn main() -> eframe::Result {
    if !system::single_instance() {
        return Ok(());
    }
    astrodesk::update::cleanup();
    capture::dpi_aware();
    eframe::run_native(
        "AstroDesk",
        ui::window_options(),
        Box::new(|cc| {
            let app = ui::App::new(&cc.egui_ctx, Config::load());
            app.host.start();
            Ok(Box::new(app))
        }),
    )
}
