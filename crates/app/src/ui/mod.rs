//! Interfaccia: stato generale e scelta della pagina.

mod home;
mod session;
mod settings;
pub mod theme;
mod update;

use crate::config::Config;
use crate::host::Host;
use crate::viewer::{parse_id, Session};
use crate::{input, system};
use eframe::egui;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

const ICON: &[u8] = include_bytes!("../../assets/icon.png");

#[derive(PartialEq, Clone, Copy)]
pub enum Page {
    Home,
    Settings,
}

pub struct App {
    pub host: Arc<Host>,
    pub page: Page,
    target: String,
    password: String,
    relay_edit: String,
    fixed_edit: String,
    /// testo e true se è un errore
    message: Option<(String, bool)>,
    /// indirizzo in corso e risultato in arrivo
    connecting: Option<(String, Receiver<std::io::Result<Session>>)>,
    remote: Option<session::Remote>,
    renaming: Option<(String, String)>,
    focus_password: bool,
    autostart: bool,
    had_session: bool,
    logo: egui::TextureHandle,
    update: update::Updater,
}

pub fn window_options() -> eframe::NativeOptions {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("AstroDesk")
        .with_inner_size([980.0, 620.0])
        .with_min_inner_size([720.0, 520.0]);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(ICON) {
        viewport = viewport.with_icon(icon);
    }
    eframe::NativeOptions { viewport, ..Default::default() }
}

impl App {
    pub fn new(ctx: &egui::Context, config: Config) -> Self {
        theme::apply(ctx);
        let icon = eframe::icon_data::from_png_bytes(ICON).unwrap_or_default();
        let size = [icon.width as usize, icon.height as usize];
        let image = egui::ColorImage::from_rgba_unmultiplied(size, &icon.rgba);
        let logo = ctx.load_texture(
            "logo",
            image,
            egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear)),
        );
        let (relay_edit, fixed_edit) = (config.relay.clone(), config.fixed_password.clone());
        let wake = ctx.clone();
        Self {
            host: Host::new(config, downloads(), Box::new(move || wake.request_repaint())),
            page: Page::Home,
            target: String::new(),
            password: String::new(),
            relay_edit,
            fixed_edit,
            message: None,
            connecting: None,
            remote: None,
            renaming: None,
            focus_password: false,
            autostart: system::autostart(),
            had_session: false,
            logo,
            update: update::Updater::start(ctx),
        }
    }

    pub fn connect(&mut self, ctx: &egui::Context, target: &str, password: &str) {
        let (tx, rx) = channel();
        // L'ID si salva senza spazi, così non finisce due volte nei recenti
        let target = parse_id(target).unwrap_or_else(|| target.trim().to_string());
        let relay = self.host.config.lock().unwrap().relay.clone();
        self.message = None;
        self.connecting = Some((target.clone(), rx));
        let (ctx, password) = (ctx.clone(), password.to_string());
        std::thread::spawn(move || {
            let wake = ctx.clone();
            let wake = move || wake.request_repaint();
            let _ = tx.send(Session::connect(&target, &password, &relay, downloads(), wake));
            ctx.request_repaint();
        });
    }

    fn poll_connection(&mut self) {
        let Some((target, rx)) = &self.connecting else { return };
        let Ok(result) = rx.try_recv() else { return };
        let target = target.clone();
        self.connecting = None;
        match result {
            Ok(session) => {
                input::keyboard_sink(session.key_sender());
                self.password.clear();
                let mut c = self.host.config.lock().unwrap();
                c.remember(&target);
                c.save();
                let name = c.recents[0].name.clone();
                self.remote =
                    Some(session::Remote::new(session, if name.is_empty() { target } else { name }));
            }
            Err(e) => self.message = Some((e.to_string(), true)),
        }
    }

    /// Avviso sempre visibile mentre qualcuno controlla questo PC.
    fn controlled_banner(&self, ctx: &egui::Context) {
        let Some((who, time)) = self.host.active_session() else { return };
        let frame = egui::Frame::new().fill(theme::DANGER).inner_margin(egui::Margin::symmetric(20, 8));
        egui::TopBottomPanel::top("avviso").frame(frame).show_separator_line(false).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Questo PC è controllato").font(theme::semibold(15.0)));
                ui.label(format!("da {who}, {}", theme::duration(time)));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Disconnetti").clicked() {
                        self.host.kick();
                    }
                });
            });
        });
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
    }
}

pub fn downloads() -> std::path::PathBuf {
    crate::config::home_dir().join("Downloads").join("AstroDesk")
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.poll_connection();
        // Quando qualcuno si collega la finestra torna visibile: niente controllo di nascosto
        let controlled = self.host.active_session().is_some();
        if controlled && !self.had_session {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        self.had_session = controlled;
        self.controlled_banner(ctx);
        self.update_banner(ctx);
        if self.remote.is_some() {
            self.session(ctx);
        } else if self.page == Page::Settings {
            self.settings(ctx);
        } else {
            self.home(ctx);
        }
    }
}
