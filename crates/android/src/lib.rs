//! App Android di AstroDesk: solo il lato di chi controlla un PC.
//! Interfaccia e gesti si compilano anche sul PC, così si provano senza telefono.

pub mod app;
mod gesti;
mod sessione;
pub mod sistema;
mod tasti;

/// Testo nella lingua scelta all'avvio.
fn tr(it: &'static str, en: &'static str) -> &'static str {
    if astrodesk::ui::i18n::english() {
        en
    } else {
        it
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
fn android_main(android: eframe::egui_winit::winit::platform::android::activity::AndroidApp) {
    use eframe::egui_wgpu::{WgpuSetup, WgpuSetupCreateNew};
    use std::sync::Arc;

    let italiano = android.config().language().is_some_and(|l| l.eq_ignore_ascii_case("it"));
    astrodesk::ui::i18n::set(if italiano { "it" } else { "en" });
    sistema::avvia(&android);
    let dati = android.internal_data_path().unwrap_or_else(std::env::temp_dir);

    let mut opzioni = eframe::NativeOptions { android_app: Some(android), ..Default::default() };
    // Alcune GPU dei telefoni non arrivano ai limiti che egui chiede per i PC
    opzioni.wgpu_options.wgpu_setup = WgpuSetup::CreateNew(WgpuSetupCreateNew {
        device_descriptor: Arc::new(|adattatore| {
            let limiti =
                eframe::wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adattatore.limits());
            eframe::wgpu::DeviceDescriptor {
                label: Some("astrodesk"),
                required_limits: limiti,
                ..Default::default()
            }
        }),
        ..Default::default()
    });
    let esito = eframe::run_native(
        "AstroDesk",
        opzioni,
        Box::new(|cc| Ok(Box::new(app::App::new(&cc.egui_ctx, dati)))),
    );
    if let Err(e) = esito {
        eprintln!("AstroDesk: {e}");
    }
    // winit non può ripartire nello stesso processo: alla prossima apertura ne serve uno nuovo
    std::process::exit(0);
}
