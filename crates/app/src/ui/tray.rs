//! Icona nell'area di notifica (Windows e macOS): chiudendo la finestra AstroDesk resta
//! attivo e raggiungibile; l'icona la riapre.

#[cfg(any(windows, target_os = "macos"))]
use super::i18n::t;
use eframe::egui;

#[cfg(any(windows, target_os = "macos"))]
pub struct Tray {
    _icon: tray_icon::TrayIcon,
}

#[cfg(not(any(windows, target_os = "macos")))]
pub struct Tray;

/// Crea l'icona; None se il sistema non la supporta.
#[cfg(any(windows, target_os = "macos"))]
pub fn create(ctx: &egui::Context, png: &[u8]) -> Option<Tray> {
    use tray_icon::menu::{Menu, MenuEvent, MenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    let image = eframe::icon_data::from_png_bytes(png).ok()?;
    let icon = Icon::from_rgba(image.rgba, image.width, image.height).ok()?;
    let open = MenuItem::new(t("Apri AstroDesk"), true, None);
    let quit = MenuItem::new(t("Esci"), true, None);
    let menu = Menu::new();
    menu.append_items(&[&open, &quit]).ok()?;
    let tray = TrayIconBuilder::new()
        .with_icon(icon)
        .with_tooltip("AstroDesk")
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()
        .ok()?;

    let (open_id, quit_id) = (open.id().clone(), quit.id().clone());
    let c = ctx.clone();
    MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
        if e.id == open_id {
            show(&c);
        } else if e.id == quit_id {
            std::process::exit(0);
        }
    }));
    let c = ctx.clone();
    TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
        let left_click = matches!(
            e,
            TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. }
                | TrayIconEvent::DoubleClick { .. }
        );
        if left_click {
            show(&c);
        }
    }));
    Some(Tray { _icon: tray })
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn create(_ctx: &egui::Context, _png: &[u8]) -> Option<Tray> {
    None
}

/// Riporta la finestra in primo piano.
pub fn show(ctx: &egui::Context) {
    // Su Windows una finestra nascosta non ridisegna: si passa direttamente da Win32
    #[cfg(windows)]
    crate::system::show_window(true);
    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    ctx.request_repaint();
}

/// Nasconde la finestra (l'icona resta).
pub fn hide(ctx: &egui::Context) {
    #[cfg(windows)]
    crate::system::show_window(false);
    #[cfg(not(windows))]
    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
    #[cfg(windows)]
    let _ = ctx;
}
