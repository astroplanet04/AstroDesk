//! Interfaccia: stato generale e scelta della pagina.

mod chat;
mod home;
pub mod i18n;
mod session;
mod settings;
pub mod theme;
mod tray;
mod update;

use crate::config::Config;
use crate::host::Host;
use crate::viewer::{parse_id, Session};
use crate::{input, system};
use eframe::egui;
use i18n::{fill, t};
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
    /// password dell'ultima connessione, per salvarla se riesce
    last_password: String,
    relay_edit: String,
    fixed_edit: String,
    /// finestra del codice di invito aperta
    invite_open: bool,
    reply_edit: String,
    reply_message: Option<(String, bool)>,
    /// testo e true se è un errore
    message: Option<(String, bool)>,
    /// indirizzo in corso e risultato in arrivo
    connecting: Option<(String, Receiver<std::io::Result<Session>>)>,
    remote: Option<session::Remote>,
    renaming: Option<(String, String)>,
    focus_password: bool,
    /// salvare la password del PC a cui ci si collega
    save_password: bool,
    host_chat_open: bool,
    host_chat_draft: String,
    host_chat_seen: usize,
    autostart: bool,
    #[cfg(windows)]
    service_on: bool,
    #[cfg(windows)]
    service_job: Option<std::thread::JoinHandle<Result<(), String>>>,
    had_session: bool,
    logo: egui::TextureHandle,
    tray: Option<tray::Tray>,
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
        i18n::set(&config.language);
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
            last_password: String::new(),
            relay_edit,
            fixed_edit,
            invite_open: false,
            reply_edit: String::new(),
            reply_message: None,
            message: None,
            connecting: None,
            remote: None,
            renaming: None,
            focus_password: false,
            save_password: false,
            host_chat_open: false,
            host_chat_draft: String::new(),
            host_chat_seen: 0,
            autostart: system::autostart(),
            #[cfg(windows)]
            service_on: crate::service::is_installed(),
            #[cfg(windows)]
            service_job: None,
            had_session: false,
            logo,
            tray: None,
            update: update::Updater::start(ctx),
        }
    }

    pub fn connect(&mut self, ctx: &egui::Context, target: &str, password: &str) {
        let (tx, rx) = channel();
        // L'ID si salva senza spazi, così non finisce due volte nei recenti
        let target = parse_id(target).unwrap_or_else(|| target.trim().to_string());
        let relay = self.host.config.lock().unwrap().relay.clone();
        self.message = None;
        self.last_password = password.to_string();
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
                // un codice di invito vale una volta: non finisce nei recenti
                if crate::wan::is_invite(&target) {
                    self.target.clear();
                    self.last_password.clear();
                    self.remote = Some(session::Remote::new(session, t("Codice di invito").into()));
                    return;
                }
                let mut c = self.host.config.lock().unwrap();
                let saved = self.save_password.then_some(self.last_password.as_str());
                c.remember(&target, saved);
                self.last_password.clear();
                c.save();
                let name = c.recents[0].name.clone();
                self.remote =
                    Some(session::Remote::new(session, if name.is_empty() { target } else { name }));
            }
            Err(e) => self.message = Some((e.to_string(), true)),
        }
    }

    /// Richiesta di accesso: finestra in primo piano con Accetta / Rifiuta.
    fn approval_dialog(&mut self, ctx: &egui::Context) {
        let Some(who) = self.host.pending_approval() else { return };
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        egui::Modal::new("richiesta".into()).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.label(egui::RichText::new(t("Richiesta di accesso")).font(theme::semibold(19.0)));
            ui.add_space(4.0);
            ui.label(fill("Qualcuno ({}) vuole vedere e controllare questo PC.", &[&who]));
            ui.label(theme::muted(t("Accetta solo se conosci questa persona e te l'aspettavi.")).small());
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if theme::primary(ui, true, t("Accetta")).clicked() {
                    self.host.decide(true);
                }
                if ui.button(t("Rifiuta")).clicked() {
                    self.host.decide(false);
                }
            });
        });
        ctx.request_repaint_after(std::time::Duration::from_millis(500));
    }

    /// Avviso sempre visibile mentre qualcuno controlla questo PC.
    fn controlled_banner(&mut self, ctx: &egui::Context) {
        let Some((who, time)) = self.host.active_session() else { return };
        let frame = egui::Frame::new().fill(theme::DANGER).inner_margin(egui::Margin::symmetric(20, 8));
        egui::TopBottomPanel::top("avviso").frame(frame).show_separator_line(false).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(t("Questo PC è controllato")).font(theme::semibold(15.0)));
                let name =
                    self.host.remote.lock().unwrap().as_ref().map(|h| h.name.clone()).unwrap_or_default();
                let from = if name.is_empty() { who } else { format!("{name} ({who})") };
                ui.label(fill("da {}, {}", &[&from, &theme::duration(time)]));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(t("Disconnetti")).clicked() {
                        self.host.kick();
                    }
                    let total = self.host.chat.lock().unwrap().len();
                    if self.host_chat_open {
                        self.host_chat_seen = total;
                    }
                    let unread = total - self.host_chat_seen.min(total);
                    let label = if unread > 0 { fill("Chat ({})", &[&unread]) } else { t("Chat").into() };
                    if ui.button(label).clicked() {
                        self.host_chat_open = !self.host_chat_open;
                    }
                });
            });
        });
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
    }
}

impl App {
    /// Chat sul PC controllato: pannello a destra.
    fn host_chat(&mut self, ctx: &egui::Context) {
        if self.host.active_session().is_none() {
            self.host_chat_open = false;
            self.host_chat_seen = 0;
            return;
        }
        // Un messaggio nuovo apre il pannello da solo
        let total = self.host.chat.lock().unwrap().len();
        if total > self.host_chat_seen && !self.host_chat_open {
            self.host_chat_open = self.host.chat.lock().unwrap().last().is_some_and(|m| !m.0);
        }
        if !self.host_chat_open {
            return;
        }
        let messages = self.host.chat.lock().unwrap().clone();
        let frame = egui::Frame::new().fill(theme::SURFACE).inner_margin(12);
        egui::SidePanel::right("chat-host").default_width(280.0).frame(frame).show(ctx, |ui| {
            ui.label(egui::RichText::new(t("Chat")).font(theme::semibold(16.0)));
            if let Some(text) = chat::panel(ui, &messages, &mut self.host_chat_draft) {
                self.host.send_chat(&text);
            }
        });
    }
}

impl App {
    /// Crea l'icona al primo giro; chiudere la finestra la nasconde se l'opzione è attiva.
    fn tray_and_close(&mut self, ctx: &egui::Context) {
        let keep = self.host.config.lock().unwrap().keep_in_tray;
        if keep && self.tray.is_none() {
            self.tray = tray::create(ctx, ICON);
            if self.tray.is_some() {
                self.watch_host(ctx);
            }
        }
        if !keep {
            self.tray = None;
        }
        let closing = ctx.input(|i| i.viewport().close_requested());
        // Durante una sessione di controllo la chiusura chiude davvero
        if closing && self.tray.is_some() && self.remote.is_none() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            tray::hide(ctx);
        }
    }

    /// Con la finestra nascosta l'interfaccia non gira: un thread la riapre quando
    /// qualcuno chiede di entrare o prende il controllo.
    fn watch_host(&self, ctx: &egui::Context) {
        let (host, ctx) = (self.host.clone(), ctx.clone());
        std::thread::spawn(move || {
            let mut was = false;
            loop {
                let now = host.pending_approval().is_some() || host.active_session().is_some();
                if now && !was {
                    tray::show(&ctx);
                }
                was = now;
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
        });
    }
}

pub fn downloads() -> std::path::PathBuf {
    crate::config::home_dir().join("Downloads").join("AstroDesk")
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.poll_connection();
        self.tray_and_close(ctx);
        // Quando qualcuno si collega la finestra torna visibile: niente controllo di nascosto
        let controlled = self.host.active_session().is_some();
        if controlled && !self.had_session {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        self.had_session = controlled;
        self.controlled_banner(ctx);
        self.approval_dialog(ctx);
        self.host_chat(ctx);
        self.update_banner(ctx);
        if self.remote.is_some() {
            self.session(ctx);
        } else if self.page == Page::Settings {
            self.settings(ctx);
        } else {
            self.home(ctx);
            self.invite_dialog(ctx);
        }
    }
}
