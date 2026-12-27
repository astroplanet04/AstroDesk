#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use astrodesk::{capture, config::Config, system, ui};

fn main() -> eframe::Result {
    // Modalità del servizio di Windows: prima del controllo dell'istanza unica
    #[cfg(windows)]
    {
        use astrodesk::{agent, service};
        let args: Vec<String> = std::env::args().skip(1).collect();
        let has = |a: &str| args.iter().any(|x| x == a);
        if has(service::SERVICE_ARG) {
            if let Err(e) = service::run_service() {
                eprintln!("{e}");
            }
            return Ok(());
        }
        if has("--install-service") {
            std::process::exit(agent::service_command(true));
        }
        if has("--uninstall-service") {
            std::process::exit(agent::service_command(false));
        }
        if service::is_agent() {
            if let Err(e) = agent::run() {
                eprintln!("{e}");
            }
            return Ok(());
        }
    }
    if !system::single_instance() {
        return Ok(());
    }
    astrodesk::update::cleanup();
    capture::dpi_aware();
    let config = Config::load();
    // Avvio con il sistema: nascosti nell'area di notifica, dove c'è (Windows, macOS)
    let background = std::env::args().any(|a| a == ui::BACKGROUND_ARG);
    eframe::run_native(
        "AstroDesk",
        ui::window_options(),
        Box::new(move |cc| {
            let mut app = ui::App::new(&cc.egui_ctx, config);
            app.host.start();
            if background {
                app.start_hidden(&cc.egui_ctx);
            }
            #[cfg(windows)]
            {
                let ctx = cc.egui_ctx.clone();
                astrodesk::agent::link(app.host.clone(), move || ctx.request_repaint());
            }
            Ok(Box::new(app))
        }),
    )
}
